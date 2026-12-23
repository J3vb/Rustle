//! Build as an example of a pinned CLI from 0.3.0 on. Its own demo only lives in memory.
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use rustle_accounts::{KeyringKeySlot, MemorySecrets, OAuthClients, SecretKind, SecretStore, StoredCredentials, preset};
use rustle_domain::Provider;
use rustle_engine::{SyncOptions, fake::FakeBackend, sync_account};
use rustle_storage::{Store, Vault, paths::AppPaths};

#[tokio::main]
async fn main() -> Result<()> {
    ensure!(matches!(env!("CARGO_PKG_VERSION"), "0.3.0" | "0.4.0"));
    ensure!(std::env::var("RUSTLE_RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted"));
    let home = std::path::PathBuf::from(std::env::var_os("RUSTLE_HOME").context("missing test profile")?);
    let path = AppPaths::resolve().db_path();
    ensure!(home.is_absolute() && path == home.join("rustle.db") && !path.exists());
    let slot = KeyringKeySlot::for_db(path.clone());
    let key = Vault::new(&slot).open_without_password_for(&path)?.context("expected a new test profile")?;
    let store = Store::open(&path, &key)?;

    let mut cfg = preset(Provider::Custom, "demo@rustle.local", "Demo account");
    cfg.imap.host = "demo.invalid".into();
    cfg.smtp.host = "demo.invalid".into();
    let id = store.insert_account(&cfg)?;
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(id, SecretKind::Password, "demo")?;
    let creds = StoredCredentials::new(secrets, OAuthClients::default());
    let server = FakeBackend::with_demo_data();
    let sync = sync_account(&store, &server, &creds, &store.get_account(id)?, &SyncOptions::default()).await?;
    ensure!(sync.folder_errors.is_empty());
    Ok(())
}
