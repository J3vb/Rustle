//! Changing the servers of an account with its own servers ("Edit account
//! settings"): new servers are kept only when signing in there works, and a
//! password never goes unencrypted to another computer.

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use std::sync::Arc;

use rustle_accounts::{FakeAuthorizer, MemorySecrets, OAuthClients, StoredCredentials, preset};
use rustle_domain::{AccountConfig, FolderRole, Provider, Secret};
use rustle_engine::fake::FakeBackend;
use rustle_engine::setup::AccountSetup;
use rustle_storage::Store;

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

/// Feature list: "Edit account settings". New servers are kept only when signing in there works.
#[tokio::test]
async fn an_account_with_its_own_servers_can_move_to_new_ones() {
    use rustle_domain::{Security, ServerConfig};
    let w = world();
    let mut own = preset(Provider::Custom, "me@example.org", "Me");
    own.imap = ServerConfig { host: "imap.example.org".into(), port: 993, security: Security::Tls };
    own.smtp = ServerConfig { host: "smtp.example.org".into(), port: 587, security: Security::StartTls };
    let id = w.setup().add(own, Some(Secret::new("pw"))).await.unwrap();
    let imap = ServerConfig { host: "mail.example.org".into(), port: 993, security: Security::Tls };
    let smtp = ServerConfig { host: "mail.example.org".into(), port: 465, security: Security::Tls };

    w.server.reject_login(true);
    assert!(w.setup().sign_in(id, Some(Secret::new("pw")), Some((imap.clone(), smtp.clone()))).await.is_err());
    assert_eq!(w.store.get_account(id).unwrap().config.imap.host, "imap.example.org", "unchanged");
    w.server.reject_login(false);
    w.setup().sign_in(id, Some(Secret::new("pw")), Some((imap.clone(), smtp.clone()))).await.unwrap();
    let cfg = w.store.get_account(id).unwrap().config;
    assert_eq!((cfg.imap, cfg.smtp), (imap.clone(), smtp.clone()));

    // A provider's account keeps the provider's servers.
    let telenet_id = w.setup().add(telenet(), Some(Secret::new("pw"))).await.unwrap();
    let refused = w.setup().sign_in(telenet_id, Some(Secret::new("pw")), Some((imap.clone(), smtp))).await;
    assert!(refused.unwrap_err().to_string().contains("set by its provider"));
    // An empty server name is caught before anything goes out.
    let empty = ServerConfig { host: " ".into(), port: 993, security: Security::Tls };
    assert!(w.setup().sign_in(id, Some(Secret::new("pw")), Some((empty.clone(), empty))).await.is_err());

    // Review: the password never goes unencrypted to another computer.
    let plain = ServerConfig { host: "mail.example.org".into(), port: 25, security: Security::Plain };
    let refused = w.setup().sign_in(id, Some(Secret::new("pw")), Some((imap.clone(), plain))).await;
    assert!(refused.unwrap_err().to_string().contains("no encryption"));
    let local = ServerConfig { host: "127.0.0.1".into(), port: 3025, security: Security::Plain };
    w.setup().sign_in(id, Some(Secret::new("pw")), Some((imap.clone(), local.clone()))).await.unwrap();
    assert_eq!(w.store.get_account(id).unwrap().config.smtp, local);

    // A new account cannot be added with an unencrypted server elsewhere either.
    let mut open = preset(Provider::Custom, "you@example.org", "You");
    open.imap = imap.clone();
    open.smtp = ServerConfig { host: "smtp.example.org".into(), port: 25, security: Security::Plain };
    let refused = w.setup().add(open, Some(Secret::new("pw"))).await;
    assert!(refused.unwrap_err().to_string().contains("no encryption"));

    // Review: when the new outgoing server refuses the login, nothing is saved.
    let refusing = RefusingSmtp(&w.server);
    let setup = AccountSetup { backend: &refusing, ..w.setup() };
    let other = ServerConfig { host: "smtp.elsewhere.org".into(), port: 465, security: Security::Tls };
    let refused = setup.sign_in(id, Some(Secret::new("pw")), Some((imap, other))).await;
    assert!(refused.is_err());
    assert_eq!(w.store.get_account(id).unwrap().config.smtp, local, "unchanged");
}

/// The fake server, with an outgoing server that refuses the login.
struct RefusingSmtp<'a>(&'a FakeBackend);

#[async_trait::async_trait]
impl rustle_engine::MailBackend for RefusingSmtp<'_> {
    async fn connect(
        &self,
        account: &rustle_domain::Account,
        creds: &rustle_accounts::Credentials,
    ) -> Result<Box<dyn rustle_engine::MailSession>, rustle_engine::EngineError> {
        self.0.connect(account, creds).await
    }
    async fn send(
        &self,
        account: &rustle_domain::Account,
        creds: &rustle_accounts::Credentials,
        message: rustle_protocol::smtp::OutgoingMessage,
    ) -> Result<(), rustle_engine::EngineError> {
        self.0.send(account, creds, message).await
    }
    async fn check_send(
        &self,
        _: &rustle_domain::Account,
        _: &rustle_accounts::Credentials,
    ) -> Result<(), rustle_engine::EngineError> {
        Err(rustle_engine::EngineError::Auth("535 login refused".into()))
    }
    async fn fetch_web(&self, url: &str) -> Result<(String, Vec<u8>), rustle_engine::EngineError> {
        self.0.fetch_web(url).await
    }
    async fn fetch_feed(&self, url: &str) -> Result<Vec<u8>, rustle_engine::EngineError> {
        self.0.fetch_feed(url).await
    }
    async fn unsubscribe_one_click(&self, url: &str) -> Result<(), rustle_engine::EngineError> {
        self.0.unsubscribe_one_click(url).await
    }
    async fn dav(
        &self,
        account: &rustle_domain::Account,
        creds: rustle_accounts::Credentials,
        trusted: Vec<String>,
    ) -> Result<Box<dyn rustle_engine::calendar::DavSession>, rustle_engine::EngineError> {
        self.0.dav(account, creds, trusted).await
    }
    async fn contacts(
        &self,
        account: &rustle_domain::Account,
        creds: rustle_accounts::Credentials,
    ) -> Result<Box<dyn rustle_engine::contacts::ContactSession>, rustle_engine::EngineError> {
        self.0.contacts(account, creds).await
    }
}

/// A secret store that will not take a new password.
struct LockedSecrets<'a>(&'a MemorySecrets);

impl rustle_accounts::SecretStore for LockedSecrets<'_> {
    fn get(
        &self,
        account: rustle_domain::AccountId,
        kind: rustle_accounts::SecretKind,
    ) -> Result<Option<String>, rustle_accounts::AccountsError> {
        self.0.get(account, kind)
    }
    fn set(
        &self,
        _: rustle_domain::AccountId,
        _: rustle_accounts::SecretKind,
        _: &str,
    ) -> Result<(), rustle_accounts::AccountsError> {
        Err(rustle_accounts::AccountsError::Secret("locked".into()))
    }
    fn delete(
        &self,
        account: rustle_domain::AccountId,
        kind: rustle_accounts::SecretKind,
    ) -> Result<(), rustle_accounts::AccountsError> {
        self.0.delete(account, kind)
    }
}

/// Review finding: the new password was stored before the new servers. When one of the
/// two cannot be saved, the account keeps its old servers and its old password.
#[tokio::test]
async fn servers_and_password_change_together_or_not_at_all() {
    use rustle_accounts::{SecretKind, SecretStore};
    use rustle_domain::{Security, ServerConfig};
    let w = world();
    let mut own = preset(Provider::Custom, "me@example.org", "Me");
    own.imap = ServerConfig { host: "imap.example.org".into(), port: 993, security: Security::Tls };
    own.smtp = ServerConfig { host: "smtp.example.org".into(), port: 587, security: Security::StartTls };
    // An account created before passwords were bound to its servers.
    let id = w.store.insert_account(&own).unwrap();
    w.secrets.set(id, SecretKind::Password, "old-pw").unwrap();
    let imap = ServerConfig { host: "mail.example.org".into(), port: 993, security: Security::Tls };
    let smtp = ServerConfig { host: "mail.example.org".into(), port: 465, security: Security::Tls };

    let locked = LockedSecrets(&w.secrets);
    let setup = AccountSetup { secrets: &locked, ..w.setup() };
    assert!(setup.sign_in(id, Some(Secret::new("new-pw")), Some((imap, smtp))).await.is_err());
    let cfg = w.store.get_account(id).unwrap().config;
    assert_eq!((cfg.imap, cfg.smtp), (own.imap, own.smtp), "the old servers stay");
    assert_eq!(w.secrets.get(id, SecretKind::Password).unwrap().as_deref(), Some("old-pw"));
}

#[tokio::test]
async fn a_restored_database_can_reuse_an_account_id_without_reusing_its_password() {
    use rustle_accounts::{CredentialSource, Credentials, SecretKind, SecretStore};

    for same_servers in [true, false] {
        let mut w = world();
        let mut cfg = telenet();
        cfg.provider = Provider::Custom;
        let id = w.setup().add(cfg.clone(), Some(Secret::new("first"))).await.unwrap();
        w.setup().sign_in(id, Some(Secret::new("old")), None).await.unwrap();
        w.secrets.set(id, SecretKind::Password, "legacy").unwrap();

        // Restore a snapshot from before the first account was added, keeping the same keyring.
        w.store = Store::open_in_memory().unwrap();
        cfg.email = "other@example.org".into();
        cfg.username.clone_from(&cfg.email);
        if !same_servers {
            cfg.imap.host = "imap.example.org".into();
        }

        let added = w.setup().add(cfg, Some(Secret::new("new"))).await.unwrap();
        assert_eq!(added, id);
        let account = w.store.get_account(added).unwrap();
        assert_eq!(w.creds.credentials(&account).await.unwrap(), Credentials::Password("new".into()));
        assert!(w.secrets.get(added, SecretKind::Password).unwrap().is_none());
        w.setup().sign_in(added, Some(Secret::new("updated")), None).await.unwrap();
        assert_eq!(w.creds.credentials(&account).await.unwrap(), Credentials::Password("updated".into()));
    }
}

#[tokio::test]
async fn restored_preset_accounts_stay_hidden_until_the_verified_credential_is_saved() {
    use rustle_accounts::{AccountsError, SecretKind, SecretStore};
    use rustle_domain::{AccountId, AuthKind};
    use rustle_storage::DbKey;

    struct Observed<'a> {
        reader: Store,
        secrets: &'a MemorySecrets,
        locked: bool,
    }

    impl SecretStore for Observed<'_> {
        fn get(&self, id: AccountId, kind: SecretKind) -> Result<Option<String>, AccountsError> {
            self.secrets.get(id, kind)
        }

        fn set(&self, id: AccountId, kind: SecretKind, value: &str) -> Result<(), AccountsError> {
            assert!(self.reader.list_accounts().unwrap().is_empty(), "account visible before keyring write");
            if self.locked {
                return Err(AccountsError::Secret("locked".into()));
            }
            self.secrets.set(id, kind, value)
        }

        fn delete(&self, id: AccountId, kind: SecretKind) -> Result<(), AccountsError> {
            self.secrets.delete(id, kind)
        }
    }

    let cases = [
        (Provider::Gmail, AuthKind::OAuth2),
        (Provider::Microsoft, AuthKind::OAuth2),
        (Provider::Gmail, AuthKind::Password),
        (Provider::Telenet, AuthKind::Password),
    ];
    for (provider, auth) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut w = world();
        let id = w.store.insert_account(&preset(provider, "old@example.org", "Old")).unwrap();
        let (kind, expected) = match auth {
            AuthKind::OAuth2 => (SecretKind::RefreshToken, "fake-refresh"),
            AuthKind::Password => (SecretKind::Password, "new"),
        };
        w.secrets.set(id, kind, "old").unwrap();
        let db = dir.path().join("restored.db");
        let key = DbKey::generate().unwrap();
        w.store = Store::open(&db, &key).unwrap();
        let reader = Store::open(&db, &key).unwrap();
        let mut observed = Observed { reader, secrets: &w.secrets, locked: true };
        let mut cfg = preset(provider, "new@example.org", "New");
        cfg.auth = auth;
        let password = || (auth == AuthKind::Password).then(|| Secret::new("new"));
        let setup = AccountSetup { secrets: &observed, ..w.setup() };
        assert!(setup.add(cfg.clone(), password()).await.is_err());
        assert!(observed.reader.list_accounts().unwrap().is_empty());
        assert_eq!(w.secrets.get(id, kind).unwrap().as_deref(), Some("old"));

        observed.locked = false;
        let setup = AccountSetup { secrets: &observed, ..w.setup() };
        assert_eq!(setup.add(cfg.clone(), password()).await.unwrap(), id);
        assert_eq!(observed.reader.get_account(id).unwrap().config, cfg);
        assert_eq!(w.secrets.get(id, kind).unwrap().as_deref(), Some(expected));
    }
}

#[tokio::test]
async fn a_failed_keyring_write_leaves_the_restored_database_and_password_unchanged() {
    use rustle_accounts::{CredentialSource, Credentials};

    let mut w = world();
    let mut cfg = telenet();
    cfg.provider = Provider::Custom;
    let id = w.setup().add(cfg.clone(), Some(Secret::new("old"))).await.unwrap();
    let previous = w.store.get_account(id).unwrap();
    w.store = Store::open_in_memory().unwrap();
    let locked = LockedSecrets(&w.secrets);
    let setup = AccountSetup { secrets: &locked, ..w.setup() };
    assert!(setup.add(cfg, Some(Secret::new("failed"))).await.is_err());
    assert!(w.store.list_accounts().unwrap().is_empty());
    assert_eq!(w.creds.credentials(&previous).await.unwrap(), Credentials::Password("old".into()));
}

#[tokio::test]
async fn smtp_must_accept_add_and_password_only_sign_in_before_any_secret_is_saved() {
    use rustle_accounts::{SecretKind, SecretStore};
    let w = world();
    let refusing = RefusingSmtp(&w.server);
    let setup = AccountSetup { backend: &refusing, ..w.setup() };
    assert!(setup.add(telenet(), Some(Secret::new("bad"))).await.is_err());
    assert!(w.store.list_accounts().unwrap().is_empty());
    let id = w.setup().add(telenet(), Some(Secret::new("old"))).await.unwrap();
    assert!(setup.sign_in(id, Some(Secret::new("bad")), None).await.is_err());
    assert_eq!(w.secrets.get(id, SecretKind::Password).unwrap().as_deref(), Some("old"));
}

#[tokio::test]
async fn a_server_change_binds_the_password_and_later_password_edits_to_those_servers() {
    use rustle_accounts::{CredentialSource, Credentials, SecretKind, SecretStore};

    let w = world();
    let mut cfg = telenet();
    cfg.provider = Provider::Custom;
    let id = w.setup().add(cfg.clone(), Some(Secret::new("first"))).await.unwrap();
    let original = w.store.get_account(id).unwrap();
    cfg.imap.port += 1;
    w.setup().sign_in(id, Some(Secret::new("second")), Some((cfg.imap, cfg.smtp))).await.unwrap();
    let updated = w.store.get_account(id).unwrap();
    let stale_prompt = w.setup().sign_in_existing(&original, Some(Secret::new("stale"))).await;
    assert!(stale_prompt.unwrap_err().to_string().contains("account changed"));
    assert!(w.creds.credentials(&original).await.is_err(), "a stale reader cannot use the new password");
    assert_eq!(w.creds.credentials(&updated).await.unwrap(), Credentials::Password("second".into()));
    assert!(w.secrets.get(id, SecretKind::Password).unwrap().is_none());

    w.setup().sign_in(id, Some(Secret::new("third")), None).await.unwrap();
    assert_eq!(w.creds.credentials(&updated).await.unwrap(), Credentials::Password("third".into()));
    let mut stale = updated;
    stale.config.smtp.host = "different.example.org".into();
    assert!(w.creds.credentials(&stale).await.is_err());
    w.setup().remove(id).unwrap();
    assert!(w.secrets.get(id, SecretKind::ServerPassword).unwrap().is_none());
}

/// Review finding B3: a calendar address typed for the old provider kept getting the
/// account's password, also the new one, after the account moved to another provider.
#[tokio::test]
async fn a_typed_calendar_address_does_not_follow_the_account_to_another_provider() {
    use rustle_domain::{Security, ServerConfig};
    use rustle_engine::calendar::{calendar_address, set_calendar_address, trusted_hosts_with};
    use rustle_protocol::caldav::host_is_trusted;

    let server = |host: &str, port| ServerConfig { host: host.into(), port, security: Security::Tls };
    // New IMAP server, new SMTP server, and whether the typed address stays.
    let moves = [
        (server("imap.example.net", 993), server("smtp.example.net", 465), false),
        // The same provider under another name already trusts that host.
        (server("mail.example.org", 993), server("mail.example.org", 465), true),
        // Another port or another outgoing server is still the same mailbox.
        (server("imap.example.org", 994), server("smtp.example.net", 465), true),
    ];
    for (imap, smtp, stays) in moves {
        let w = world();
        let mut own = preset(Provider::Custom, "me@example.org", "Me");
        own.imap = server("imap.example.org", 993);
        own.smtp = server("smtp.example.org", 465);
        let id = w.setup().add(own, Some(Secret::new("old-pw"))).await.unwrap();
        set_calendar_address(&w.store, id, "https://dav.example.org/").unwrap();
        w.store.upsert_calendar(id, "https://dav.example.org/cal/work/", "Work", None).unwrap();

        // A move that fails changes nothing.
        w.server.reject_login(true);
        assert!(w.setup().sign_in(id, Some(Secret::new("new-pw")), Some((imap.clone(), smtp.clone()))).await.is_err());
        assert!(calendar_address(&w.store, id).unwrap().is_some());
        w.server.reject_login(false);

        w.setup().sign_in(id, Some(Secret::new("new-pw")), Some((imap.clone(), smtp))).await.unwrap();
        let account = w.store.get_account(id).unwrap();
        let address = calendar_address(&w.store, id).unwrap();
        assert_eq!(address.is_some(), stays, "{}", imap.host);
        // The hosts the next calendar sync may show the new password to.
        let trusted = trusted_hosts_with(&account, address.as_deref());
        assert_eq!(host_is_trusted("dav.example.org", &trusted), stays, "{}", imap.host);
        assert_eq!(w.store.list_calendars(id).unwrap().len(), usize::from(stays), "{}", imap.host);
    }
}
