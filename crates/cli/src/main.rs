//! `rustle-cli`: the engine without the UI. Useful for setting up accounts,
//! testing a server connection and watching sync logs in a terminal.

#![expect(clippy::print_stdout, reason = "a command-line tool prints its answers")]

use std::io::Write;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use rustle_accounts::oauth::{OAuthClients, OAuthSource};
use rustle_accounts::presets::guess_provider;
use rustle_accounts::{
    BrowserAuthorizer, CredentialSource, KeyringSecrets, MemorySecrets, SecretKind, SecretStore, StoredCredentials,
    preset,
};
use rustle_domain::{AccountId, AuthKind, FolderId, Provider, Security};
use rustle_engine::fake::FakeBackend;
use rustle_engine::setup::AccountSetup;
use rustle_engine::{ImapBackend, MailBackend, SyncOptions, SyncReport, sync_account};
use rustle_storage::paths::AppPaths;
use rustle_storage::{Store, StoreError, Vault};
use rustle_telemetry::TelemetryOptions;

#[derive(Parser)]
#[command(name = "rustle-cli", about = "Rustle mail engine from the command line")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Show where the database, logs and config live.
    Paths,
    #[command(subcommand)]
    Accounts(AccountsCmd),
    /// Sync one account, or all of them.
    Sync {
        #[arg(long)]
        account: Option<i64>,
    },
    /// List folders with unread/total counts.
    Folders {
        #[arg(long)]
        account: Option<i64>,
    },
    /// List the newest messages in a folder.
    Messages {
        folder: i64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Send a plain-text test message.
    Send {
        #[arg(long)]
        account: i64,
        #[arg(long)]
        to: String,
        #[arg(long, default_value = "Test from Rustle")]
        subject: String,
        #[arg(long, default_value = "Sent by rustle-cli.")]
        body: String,
    },
    /// Add a demo account filled from the built-in fake server (no network).
    Demo,
}

#[derive(Subcommand)]
enum AccountsCmd {
    List,
    /// Add an account. Telenet, Gmail and Outlook settings are filled in from the email address.
    Add {
        #[arg(long)]
        email: String,
        #[arg(long)]
        name: Option<String>,
        /// telenet, gmail, microsoft or custom. Guessed from the email if left out.
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        username: Option<String>,
        #[arg(long)]
        imap_host: Option<String>,
        #[arg(long)]
        imap_port: Option<u16>,
        /// tls or plain
        #[arg(long)]
        imap_security: Option<String>,
        #[arg(long)]
        smtp_host: Option<String>,
        #[arg(long)]
        smtp_port: Option<u16>,
        /// tls, starttls or plain
        #[arg(long)]
        smtp_security: Option<String>,
    },
    /// Enter the password again, or redo the OAuth sign-in.
    Signin {
        id: i64,
    },
    /// Remove an account. Local drafts and queued mail require explicit confirmation.
    Remove {
        id: i64,
        /// Permanently delete local drafts and all Outbox mail, including scheduled messages.
        #[arg(long)]
        discard_local_mail: bool,
    },
}

/// Open the encrypted database; asks for the unlock password when one is set.
fn open_store(paths: &AppPaths) -> Result<Store> {
    let slot = rustle_accounts::KeyringKeySlot::for_db(paths.db_path());
    let vault = Vault::new(&slot);
    let key = match vault.open_without_password_for(&paths.db_path()) {
        Ok(Some(key)) => key,
        Ok(None) => {
            let password = zeroize::Zeroizing::new(rpassword::prompt_password("Rustle unlock password: ")?);
            vault.unlock(&password)?
        }
        Err(rustle_storage::VaultError::MissingKey) => bail!(
            "the database at {} cannot be opened because its saved key is missing; start the app to start fresh",
            paths.db_path().display()
        ),
        Err(e) => return Err(e.into()),
    };
    let store = match Store::open(paths.db_path(), &key) {
        Err(StoreError::WrongKey) => bail!(
            "the database at {} cannot be opened with the saved key; start the app to start fresh",
            paths.db_path().display()
        ),
        r => r.context("opening database")?,
    };
    if let Ok(accounts) = store.list_accounts() {
        let ids: Vec<_> = accounts.into_iter().map(|a| a.id).collect();
        if let Err(e) = slot.migrate_legacy_profile(&store, &ids, &KeyringSecrets) {
            tracing::warn!(error = %e, "could not migrate legacy keyring entries to scoped RUSTLE_HOME service");
        }
    }
    Ok(store)
}

/// Strip control characters (including ANSI ESC / CR / LF) before printing untrusted mail/account text to a terminal.
fn clean_terminal_text(s: &str) -> String {
    s.chars().map(|c| if c == '\t' { ' ' } else { c }).filter(|c| !c.is_control()).collect()
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let paths = AppPaths::resolve();
    if let Cmd::Paths = cli.command {
        println!("database: {}", paths.db_path().display());
        println!("logs:     {}", paths.log_dir().display());
        println!("oauth:    {}", paths.oauth_clients().display());
        return Ok(());
    }
    let _telemetry = rustle_telemetry::init(TelemetryOptions {
        log_dir: if matches!(cli.command, Cmd::Demo) { None } else { Some(paths.log_dir()) },
        file_prefix: "rustle-cli".into(),
        console: true,
        ..Default::default()
    });
    if let Cmd::Demo = cli.command {
        // Keep demo isolated in memory so it never pollutes the user's real database.
        let demo_store = Store::open_in_memory().context("opening in-memory demo store")?;
        let mut cfg = preset(Provider::Custom, "demo@rustle.local", "Demo account");
        cfg.imap.host = "demo.invalid".into();
        cfg.smtp.host = "demo.invalid".into();
        let id = demo_store.insert_account(&cfg)?;
        let demo_secrets = Arc::new(MemorySecrets::default());
        demo_secrets.set(id, SecretKind::Password, "demo")?;
        let creds = StoredCredentials::new(demo_secrets, OAuthClients::default());
        let backend: &dyn MailBackend = &FakeBackend::with_demo_data();
        let r =
            sync_account(&demo_store, backend, &creds, &demo_store.get_account(id)?, &SyncOptions::default()).await?;
        writeln!(
            std::io::stdout(),
            "in-memory demo synced {} folders and {} messages (real database untouched)",
            r.folders,
            r.new_messages
        )?;
        return Ok(());
    }
    let store = open_store(&paths)?;
    let secrets: Arc<dyn SecretStore> = Arc::new(KeyringSecrets);
    let oauth = OAuthSource::File(paths.oauth_clients());

    match cli.command {
        Cmd::Paths | Cmd::Demo => unreachable!(),
        Cmd::Accounts(cmd) => {
            let creds = StoredCredentials::new(secrets.clone(), oauth.clone());
            let authorizer = BrowserAuthorizer::new(oauth);
            let setup = AccountSetup {
                store: &store,
                backend: &ImapBackend,
                secrets: secrets.as_ref(),
                authorizer: &authorizer,
                credentials: &creds,
            };
            accounts(cmd, &setup, prompt).await?;
        }
        Cmd::Sync { account } => {
            // Read oauth_clients.toml only when a selected account needs a token.
            let creds = StoredCredentials::new(secrets, oauth);
            sync_selected_accounts(&store, &ImapBackend, &creds, account, &mut std::io::stdout()).await?;
        }
        Cmd::Folders { account } => {
            for acc in select_accounts(&store, account)? {
                writeln!(std::io::stdout(), "{} ({})", clean_terminal_text(&acc.config.email), acc.id)?;
                for f in store.list_folders(acc.id)? {
                    writeln!(
                        std::io::stdout(),
                        "  [{:>4}] {:<40} {:>5} unread / {:>6}",
                        f.id.0,
                        clean_terminal_text(&f.path),
                        f.unread,
                        f.total
                    )?;
                }
            }
        }
        Cmd::Messages { folder, limit } => {
            for m in store.list_messages(FolderId(folder), limit, 0)? {
                let date = chrono::DateTime::from_timestamp(m.date, 0)
                    .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
                    .unwrap_or_default();
                let from = clean_terminal_text(&m.from.as_ref().map(|a| a.display().to_string()).unwrap_or_default());
                let subject = clean_terminal_text(&m.subject);
                let mark = if m.flags.seen { ' ' } else { '*' };
                writeln!(std::io::stdout(), "{mark} {date}  {from:<30.30}  {subject}")?;
            }
        }
        Cmd::Send { account, to, subject, body } => {
            let acc = store.get_account(AccountId(account))?;
            let creds = StoredCredentials::new(secrets, oauth).credentials(&acc).await?;
            let msg = rustle_protocol::smtp::build(&rustle_protocol::smtp::Draft {
                from: &acc.config.email,
                to: &[to.as_str()],
                subject: &subject,
                body: &body,
            })?;
            rustle_protocol::smtp::send(&acc.config.smtp, &acc.config.username, &creds, msg).await?;
            println!("sent");
        }
    }
    Ok(())
}

async fn sync_selected_accounts(
    store: &Store,
    backend: &dyn MailBackend,
    creds: &dyn CredentialSource,
    account: Option<i64>,
    output: &mut impl Write,
) -> Result<()> {
    let list = select_accounts(store, account)?;
    let mut failed = 0usize;
    let opts = SyncOptions { report_arrivals: false, ..Default::default() };
    for acc in list {
        let r = sync_account(store, backend, creds, &acc, &opts).await;
        failed += usize::from(!complete_sync(&r));
        match r {
            Ok(r) => writeln!(
                output,
                "{}: {} folders, {} new, {} flag changes, {} removed, {} folder errors in {:.1}s",
                clean_terminal_text(&acc.config.email),
                r.folders,
                r.new_messages,
                r.flag_changes,
                r.removed_messages,
                r.folder_errors.len(),
                r.duration.as_secs_f32()
            )?,
            Err(e) => {
                // The server's words can hold terminal escape codes.
                writeln!(
                    output,
                    "{}: FAILED: {}",
                    clean_terminal_text(&acc.config.email),
                    clean_terminal_text(&e.to_string())
                )?
            }
        }
    }
    if failed > 0 {
        bail!("{failed} account(s) failed to sync");
    }
    Ok(())
}

fn complete_sync(report: &Result<SyncReport, rustle_engine::EngineError>) -> bool {
    report.as_ref().is_ok_and(|r| r.folder_errors.is_empty())
}

fn select_accounts(store: &Store, account: Option<i64>) -> Result<Vec<rustle_domain::Account>> {
    match account {
        Some(id) => Ok(vec![store.get_account(AccountId(id)).with_context(|| format!("unknown account {id}"))?]),
        None => Ok(store.list_accounts()?),
    }
}

async fn accounts(
    cmd: AccountsCmd,
    setup: &AccountSetup<'_>,
    prompt: impl FnOnce(&rustle_domain::AccountConfig) -> Result<Option<rustle_domain::Secret>>,
) -> Result<()> {
    let store = setup.store;
    match cmd {
        AccountsCmd::List => {
            for a in store.list_accounts()? {
                let c = &a.config;
                writeln!(
                    std::io::stdout(),
                    "[{}] {} <{}> {} imap={}:{} smtp={}:{} auth={}",
                    a.id.0,
                    clean_terminal_text(&c.display_name),
                    clean_terminal_text(&c.email),
                    c.provider.as_str(),
                    clean_terminal_text(&c.imap.host),
                    c.imap.port,
                    clean_terminal_text(&c.smtp.host),
                    c.smtp.port,
                    c.auth.as_str()
                )?;
            }
        }
        AccountsCmd::Add {
            email,
            name,
            provider,
            username,
            imap_host,
            imap_port,
            imap_security,
            smtp_host,
            smtp_port,
            smtp_security,
        } => {
            let provider = match provider {
                Some(p) => Provider::parse(&p).with_context(|| format!("unknown provider {p}"))?,
                None => guess_provider(&email),
            };
            let mut cfg = preset(provider, &email, name.as_deref().unwrap_or(&email));
            if let Some(u) = username {
                cfg.username = u;
            }
            if let Some(h) = imap_host {
                cfg.imap.host = h;
            }
            if let Some(p) = imap_port {
                cfg.imap.port = p;
            }
            if let Some(s) = imap_security {
                cfg.imap.security = Security::parse(&s).with_context(|| format!("bad security {s}"))?;
            }
            if let Some(h) = smtp_host {
                cfg.smtp.host = h;
            }
            if let Some(p) = smtp_port {
                cfg.smtp.port = p;
            }
            if let Some(s) = smtp_security {
                cfg.smtp.security = Security::parse(&s).with_context(|| format!("bad security {s}"))?;
            }
            can_add(store, &cfg)?;
            let placeholder = (cfg.auth == AuthKind::Password).then(|| rustle_domain::Secret::new(cfg.email.clone()));
            rustle_engine::setup::validate(&cfg, placeholder.as_ref()).map_err(|e| anyhow::anyhow!("{e}"))?;
            let password = prompt(&cfg)?;
            let id = setup.add(cfg, password).await?;
            println!("credentials saved to the system keychain");
            println!("account {} added; run `rustle-cli sync --account {}`", id.0, id.0);
        }
        AccountsCmd::Signin { id } => {
            let acc = store.get_account(AccountId(id))?;
            setup.sign_in_existing(&acc, prompt(&acc.config)?).await?;
            println!("credentials saved to the system keychain");
        }
        AccountsCmd::Remove { id, discard_local_mail } => {
            setup.remove_with_confirmation(AccountId(id), || {
                let warning = rustle_engine::setup::ACCOUNT_REMOVAL_WARNING;
                if !discard_local_mail {
                    return Err(rustle_engine::EngineError::Invalid(format!(
                        "Account {id} kept. {warning} To confirm, run \
                         `rustle-cli accounts remove {id} --discard-local-mail`."
                    )));
                }
                writeln!(std::io::stderr(), "Removing account {id}. {warning}")
                    .map_err(|e| rustle_engine::EngineError::Invalid(format!("Could not print warning: {e}")))
            })?;
            println!("removed");
        }
    }
    Ok(())
}

/// What the app refuses too: IMAP over STARTTLS (never supported) and an address added twice.
fn can_add(store: &Store, cfg: &rustle_domain::AccountConfig) -> Result<()> {
    if cfg.imap.security == Security::StartTls {
        bail!("IMAP with STARTTLS is not supported; use port 993 with TLS");
    }
    let wanted = cfg.email.trim().to_lowercase();
    if store.list_accounts()?.iter().any(|a| a.config.email.trim().to_lowercase() == wanted) {
        bail!("{} is already added", clean_terminal_text(cfg.email.trim()));
    }
    Ok(())
}

fn prompt(cfg: &rustle_domain::AccountConfig) -> Result<Option<rustle_domain::Secret>> {
    let email = clean_terminal_text(&cfg.email);
    if cfg.auth == AuthKind::OAuth2 {
        println!("A browser window opens for {email} sign-in...");
        return Ok(None);
    }
    let pw = rustle_domain::Secret::new(match std::env::var("RUSTLE_PASSWORD") {
        Ok(pw) => pw,
        Err(_) => rpassword::prompt_password(format!("Password for {email}: "))?,
    });
    if pw.expose().trim().is_empty() {
        bail!("the password is empty");
    }
    Ok(Some(pw))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct AccountCli {
        store: Store,
        server: FakeBackend,
        secrets: Arc<MemorySecrets>,
    }

    impl AccountCli {
        fn new() -> Self {
            Self {
                store: Store::open_in_memory().unwrap(),
                server: FakeBackend::new(),
                secrets: Arc::new(MemorySecrets::default()),
            }
        }

        async fn check_refusal(&self, id: &str) {
            let accounts = self.store.list_accounts().unwrap();
            let drafts = self.store.list_drafts().unwrap();
            let pending = self.store.outbox_list().unwrap();
            let error = self.run(&["remove", id], None).await.unwrap_err().to_string();
            assert!(error.contains("drafts") && error.contains("Outbox") && error.contains("scheduled"));
            assert!(error.contains(&format!("accounts remove {id} --discard-local-mail")));
            assert_eq!(self.store.list_accounts().unwrap(), accounts);
            assert_eq!(self.store.list_drafts().unwrap(), drafts);
            assert_eq!(self.store.outbox_list().unwrap(), pending);
        }

        async fn run(&self, args: &[&str], input: Option<&str>) -> Result<()> {
            let cli = Cli::try_parse_from(["rustle-cli", "accounts"].into_iter().chain(args.iter().copied()))?;
            let Cmd::Accounts(cmd) = cli.command else { panic!("expected an accounts command") };
            let creds = StoredCredentials::new(self.secrets.clone(), OAuthClients::default());
            let setup = AccountSetup {
                store: &self.store,
                backend: &self.server,
                secrets: self.secrets.as_ref(),
                authorizer: &rustle_accounts::FakeAuthorizer { refuse: true },
                credentials: &creds,
            };
            accounts(cmd, &setup, |cfg| {
                assert_eq!(cfg.auth, AuthKind::Password);
                let password = input.expect("invalid settings must be rejected before prompting");
                Ok(Some(rustle_domain::Secret::new(password)))
            })
            .await
        }
    }

    #[tokio::test]
    async fn accounts_add_saves_nothing_for_invalid_settings_or_a_rejected_login() {
        let cli = AccountCli::new();
        let bad_port = ["add", "--email", "me@telenet.be", "--imap-port", "0"];
        let error = cli.run(&bad_port, None).await.unwrap_err();
        assert!(error.to_string().contains("IMAP"));
        assert_eq!(cli.server.connect_count(), 0);
        assert!(cli.store.list_accounts().unwrap().is_empty());

        cli.server.reject_login(true);
        let error = cli.run(&["add", "--email", "me@telenet.be"], Some("typo")).await.unwrap_err();
        assert!(error.downcast_ref::<rustle_engine::EngineError>().unwrap().is_auth());
        assert_eq!(cli.server.connect_count(), 1);
        assert!(cli.store.list_accounts().unwrap().is_empty());
        assert_eq!(cli.secrets.get(AccountId(1), SecretKind::Password).unwrap(), None);
    }

    #[tokio::test]
    async fn accounts_signin_replaces_a_working_password_only_after_server_acceptance() {
        let cli = AccountCli::new();
        cli.run(&["add", "--email", "me@telenet.be"], Some("first")).await.unwrap();
        let account = cli.store.list_accounts().unwrap().remove(0);
        let saved = || cli.secrets.get(account.id, SecretKind::Password).unwrap();
        assert_eq!(saved().as_deref(), Some("first"));

        let id = account.id.0.to_string();
        cli.server.reject_login(true);
        let error = cli.run(&["signin", &id], Some("typo")).await.unwrap_err();
        assert!(error.downcast_ref::<rustle_engine::EngineError>().unwrap().is_auth());
        assert_eq!(cli.server.connect_count(), 2);
        assert_eq!(saved().as_deref(), Some("first"));
        assert_eq!(cli.store.get_account(account.id).unwrap().config, account.config);

        cli.server.reject_login(false);
        cli.run(&["signin", &id], Some("next")).await.unwrap();
        assert_eq!(saved().as_deref(), Some("next"));
    }

    #[tokio::test]
    async fn accounts_remove_only_clears_credentials_for_an_existing_account() {
        let cli = AccountCli::new();
        let id = AccountId(1);
        cli.secrets.set(id, SecretKind::Password, "old").unwrap();
        assert!(cli.run(&["remove", "1"], None).await.is_err());
        assert_eq!(cli.secrets.get(id, SecretKind::Password).unwrap().as_deref(), Some("old"));
        cli.run(&["add", "--email", "me@telenet.be"], Some("new")).await.unwrap();
        cli.run(&["remove", "1"], None).await.unwrap();
        assert!(cli.secrets.get(id, SecretKind::Password).unwrap().is_none());
        assert!(cli.store.list_accounts().unwrap().is_empty());
    }

    #[tokio::test]
    async fn accounts_remove_requires_confirmation_only_for_the_selected_accounts_local_mail() {
        use rustle_domain::{DraftContent, OutgoingDraft};

        let cli = AccountCli::new();
        let store = &cli.store;
        let add = |email, password| {
            let id = store.insert_account(&preset(Provider::Telenet, email, "Test")).unwrap();
            cli.secrets.set(id, SecretKind::Password, password).unwrap();
            id
        };
        let target = add("first@example.org", "first");
        let other = add("second@example.org", "second");
        let empty = add("empty@example.org", "empty");
        let password = |id| cli.secrets.get(id, SecretKind::Password).unwrap();
        let id = target.0.to_string();
        let mail = OutgoingDraft { send_at: Some(4_000_000_000_000), subject: "Later".into(), ..Default::default() };
        let draft = DraftContent { subject: "Unfinished".into(), ..Default::default() };
        let keep = store.get_account(other).unwrap();
        let queued = store.outbox_add(other, &mail, None).unwrap();
        let saved = store.save_draft(None, other, &draft).unwrap();
        let other_mail = store.outbox_get(queued).unwrap().unwrap();
        let other_draft = store.get_draft(saved).unwrap().unwrap();

        cli.run(&["remove", &empty.0.to_string()], None).await.unwrap();
        assert!(password(empty).is_none());
        let scheduled = store.outbox_add(target, &mail, None).unwrap();
        cli.check_refusal(&id).await;
        store.outbox_take(scheduled).unwrap().unwrap();
        store.save_draft(None, target, &draft).unwrap();
        cli.check_refusal(&id).await;
        store.outbox_add(target, &mail, None).unwrap();
        cli.check_refusal(&id).await;
        assert_eq!(password(target).as_deref(), Some("first"));
        assert_eq!(password(other).as_deref(), Some("second"));

        cli.run(&["remove", &id, "--discard-local-mail"], None).await.unwrap();
        assert!(password(target).is_none());
        assert_eq!(store.list_accounts().unwrap(), [keep]);
        assert_eq!(password(other).as_deref(), Some("second"));
        assert_eq!(store.outbox_list().unwrap(), [other_mail]);
        assert_eq!(store.list_drafts().unwrap(), [other_draft]);
        assert_eq!(cli.server.connect_count(), 0);
    }

    #[test]
    fn an_account_with_imap_starttls_or_added_twice_is_refused() {
        let store = Store::open_in_memory().unwrap();
        let mut cfg = preset(Provider::Custom, "me@example.org", "Me");
        cfg.imap.security = Security::StartTls;
        assert!(can_add(&store, &cfg).is_err());
        cfg.imap.security = Security::Tls;
        assert!(can_add(&store, &cfg).is_ok());
        store.insert_account(&cfg).unwrap();
        cfg.email = " Me@Example.org ".into();
        assert!(can_add(&store, &cfg).is_err());
    }

    #[tokio::test]
    async fn sync_command_counts_new_messages_and_leaves_the_app_notices_queued() {
        let cli = AccountCli::new();
        cli.run(&["add", "--email", "me@telenet.be"], Some("pw")).await.unwrap();
        let account = cli.store.list_accounts().unwrap().remove(0);
        let id = account.id.0.to_string();
        let creds = StoredCredentials::new(cli.secrets.clone(), OAuthClients::default());
        let parsed = Cli::try_parse_from(["rustle-cli", "sync", "--account", &id]).unwrap();
        let Cmd::Sync { account: selected } = parsed.command else { panic!("expected sync") };
        cli.server.add_folder("INBOX", Some(rustle_domain::FolderRole::Inbox));
        let mut output = Vec::new();
        sync_selected_accounts(&cli.store, &cli.server, &creds, selected, &mut output).await.unwrap();

        cli.server.deliver("INBOX", "Delivery", "a@example.org", 1);
        output.clear();
        sync_selected_accounts(&cli.store, &cli.server, &creds, selected, &mut output).await.unwrap();
        assert!(String::from_utf8(output).unwrap().contains("1 new"));

        let app = sync_account(&cli.store, &cli.server, &creds, &account, &SyncOptions::default()).await.unwrap();
        assert_eq!(app.new_messages, 0);
        assert_eq!(app.new_mail.len(), 1);
        assert_eq!(app.new_mail[0].subject, "Delivery");
        let later = sync_account(&cli.store, &cli.server, &creds, &account, &SyncOptions::default()).await.unwrap();
        assert!(later.new_mail.is_empty());
    }

    #[test]
    fn a_partial_sync_is_a_failed_command() {
        let mut report = SyncReport::default();
        assert!(complete_sync(&Ok(report.clone())));
        report.folder_errors.push(("INBOX".into(), "interrupted".into()));
        assert!(!complete_sync(&Ok(report)));
        assert!(!complete_sync(&Err(rustle_engine::EngineError::Server("offline".into()))));
    }

    #[tokio::test]
    async fn a_password_account_ignores_a_broken_oauth_source() {
        let account =
            rustle_domain::Account { id: AccountId(1), config: preset(Provider::Telenet, "me@telenet.be", "Me") };
        let secrets = Arc::new(MemorySecrets::default());
        secrets.set(account.id, SecretKind::Password, &std::process::id().to_string()).unwrap();
        let broken = OAuthSource::File(".".into());
        assert!(broken.clients().is_err());
        let creds = StoredCredentials::new(secrets, broken);
        assert!(creds.credentials(&account).await.is_ok());
    }

    #[test]
    fn terminal_text_loses_escape_codes() {
        assert!(!clean_terminal_text("bad \u{1b}]0;title\u{7} \u{1b}[31mred").contains('\u{1b}'));
    }
}
