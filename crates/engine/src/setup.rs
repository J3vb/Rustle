//! Adding accounts, signing in again, and removing accounts.
//!
//! A new account is only saved after the server accepted the login, so a typo
//! in the password never leaves a broken account behind.

use rustle_accounts::{Authorizer, CredentialSource, Credentials, SecretKind, SecretStore};
use rustle_domain::{Account, AccountConfig, AccountId, AuthKind, Provider, Secret, Security, ServerConfig};
use rustle_storage::Store;
use tracing::{Instrument, info, info_span, warn};

use crate::EngineError;
use crate::backend::MailBackend;

mod attempt;
mod password;
pub use attempt::SetupAttempt;

pub struct AccountSetup<'a> {
    pub store: &'a Store,
    pub backend: &'a dyn MailBackend,
    pub secrets: &'a dyn SecretStore,
    pub authorizer: &'a dyn Authorizer,
    pub credentials: &'a dyn CredentialSource,
}

/// Problems the user can fix in the form, checked before anything goes over the network.
pub fn validate(cfg: &AccountConfig, password: Option<&Secret>) -> Result<(), String> {
    let email = cfg.email.trim();
    match email.split_once('@') {
        Some((user, domain))
            if !user.is_empty()
                && !domain.is_empty()
                && !domain.starts_with('.')
                && !domain.ends_with('.')
                && !email.contains(char::is_whitespace) => {}
        _ => return Err("That doesn't look like an email address.".into()),
    }
    if cfg.username.trim().is_empty() {
        return Err("The user name is empty.".into());
    }
    for (what, s) in [("Incoming (IMAP)", &cfg.imap), ("Outgoing (SMTP)", &cfg.smtp)] {
        if s.host.trim().is_empty() {
            return Err(format!("{what} server is empty."));
        }
        if s.port == 0 {
            return Err(format!("{what} port is not set."));
        }
        // The password would go over the network as it is: only to this computer.
        if s.security == Security::Plain && !is_this_computer(&s.host) {
            return Err(format!("{what} server {} has no encryption. Pick SSL/TLS or STARTTLS.", s.host.trim()));
        }
    }
    if cfg.auth == AuthKind::Password && password.is_none_or(|p| p.expose().is_empty()) {
        return Err("Enter your password.".into());
    }
    Ok(())
}

/// A server name that means this computer itself.
fn is_this_computer(host: &str) -> bool {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

impl AccountSetup<'_> {
    /// Sign in, check the login works, then save the account and its secret.
    pub async fn add(&self, cfg: AccountConfig, password: Option<Secret>) -> Result<AccountId, EngineError> {
        self.add_inner(cfg, password, &SetupAttempt::default()).await
    }

    pub(crate) async fn add_inner(
        &self,
        cfg: AccountConfig,
        password: Option<Secret>,
        attempt: &SetupAttempt,
    ) -> Result<AccountId, EngineError> {
        let span = info_span!("add_account", provider = cfg.provider.as_str(), auth = ?cfg.auth);
        async {
            validate(&cfg, password.as_ref()).map_err(EngineError::Invalid)?;
            let wanted = cfg.email.trim().to_lowercase();
            let duplicate = || EngineError::Invalid(format!("{} is already added.", cfg.email.trim()));
            if self.store.list_accounts()?.iter().any(|a| a.config.email.trim().to_lowercase() == wanted) {
                return Err(duplicate());
            }
            let (creds, kind, secret) = self.obtain(&cfg, password).await?;
            self.verify(&cfg, &creds).await?;

            attempt.commit()?;
            let id = if cfg.provider == Provider::Custom && kind == SecretKind::Password {
                // A restored database can reuse an id still present in the keyring.
                // Replace its bound password before publishing the new account.
                self.store
                    .insert_account_once_with(&cfg, |id| password::stage(self.secrets, id, &cfg, &secret))?
                    .ok_or_else(duplicate)?
            } else {
                let id = self.store.insert_account_once(&cfg)?.ok_or_else(duplicate)?;
                if let Err(e) = self.secrets.set(id, kind, secret.expose()) {
                    warn!(error = %e, "could not save secret; account not added");
                    self.store.delete_account(id)?;
                    return Err(e.into());
                }
                id
            };
            info!(account = %id, "account added");
            Ok(id)
        }
        .instrument(span)
        .await
    }

    /// Replace the stored password or token of an existing account. With `servers`, an
    /// account with its own servers moves to them; they are only kept once the sign-in works there.
    pub async fn sign_in(
        &self,
        account: AccountId,
        password: Option<Secret>,
        servers: Option<(ServerConfig, ServerConfig)>,
    ) -> Result<(), EngineError> {
        self.sign_in_inner(account, password, servers, false, None, &SetupAttempt::default()).await
    }

    /// The CLI may have been waiting at the password prompt while the account changed.
    pub async fn sign_in_existing(&self, account: &Account, password: Option<Secret>) -> Result<(), EngineError> {
        self.ensure_unchanged(account)?;
        self.sign_in_checked(account, password, None, false, None, &SetupAttempt::default()).await
    }

    fn ensure_unchanged(&self, account: &Account) -> Result<(), EngineError> {
        let current = self.store.get_account(account.id)?.config;
        let original = &account.config;
        if current.auth != original.auth || current.imap != original.imap || current.smtp != original.smtp {
            return Err(EngineError::Invalid("The account changed. Open it again before signing in.".into()));
        }
        Ok(())
    }

    /// Hold the engine's setup lock around the final write only. Removal may happen
    /// while the browser is open, but never between confirming the row and saving its secret.
    pub(crate) async fn sign_in_inner(
        &self,
        account: AccountId,
        password: Option<Secret>,
        servers: Option<(ServerConfig, ServerConfig)>,
        use_google: bool,
        commit_lock: Option<&tokio::sync::Mutex<()>>,
        attempt: &SetupAttempt,
    ) -> Result<(), EngineError> {
        let existing = self.store.get_account(account)?;
        self.sign_in_checked(&existing, password, servers, use_google, commit_lock, attempt).await
    }

    async fn sign_in_checked(
        &self,
        existing: &Account,
        password: Option<Secret>,
        servers: Option<(ServerConfig, ServerConfig)>,
        use_google: bool,
        commit_lock: Option<&tokio::sync::Mutex<()>>,
        attempt: &SetupAttempt,
    ) -> Result<(), EngineError> {
        let account = existing.id;
        let span = info_span!("sign_in", %account, new_servers = servers.is_some());
        async {
            let mut cfg = existing.config.clone();
            if use_google {
                let gmail = rustle_accounts::preset(Provider::Gmail, &cfg.email, &cfg.display_name);
                if cfg.provider != Provider::Gmail
                    || cfg.auth != AuthKind::Password
                    || cfg.imap != gmail.imap
                    || cfg.smtp != gmail.smtp
                    || cfg.username != gmail.username
                {
                    return Err(EngineError::Invalid("Use the standard Gmail servers to sign in with Google.".into()));
                }
                cfg.auth = AuthKind::OAuth2;
            }
            if cfg.auth == AuthKind::Password && password.as_ref().is_none_or(|p| p.expose().is_empty()) {
                return Err(EngineError::Invalid("Enter your password.".into()));
            }
            if let Some((imap, smtp)) = &servers {
                if cfg.provider != Provider::Custom || cfg.auth != AuthKind::Password {
                    return Err(EngineError::Invalid("The servers of this account are set by its provider.".into()));
                }
                cfg.imap = imap.clone();
                cfg.smtp = smtp.clone();
            }
            validate(&cfg, password.as_ref()).map_err(EngineError::Invalid)?;
            let (creds, kind, secret) = self.obtain(&cfg, password).await?;
            self.verify(&cfg, &creds).await?;
            let _guard = match commit_lock {
                Some(lock) => Some(lock.lock().await),
                None => None,
            };
            // Servers and password change together: the new password never sits with the
            // old servers, nor the new servers with the old password.
            // Re-verify the account still exists under `commit_lock` so a concurrent removal
            // never leaves an orphaned secret in the OS credential store.
            self.ensure_unchanged(existing)?;
            attempt.commit()?;
            self.credentials.invalidate(account);
            let save = || self.secrets.set(account, kind, secret.expose()).map_err(EngineError::from);
            if use_google {
                self.store.enable_google_with(account, save)?;
                if let Err(e) = self.secrets.delete(account, SecretKind::Password) {
                    warn!(error = %e, "could not remove the old Gmail app password");
                }
            } else if cfg.provider == Provider::Custom && kind == SecretKind::Password {
                self.store.set_servers_with(account, &existing.config, &cfg.imap, &cfg.smtp, || {
                    password::stage(self.secrets, account, &cfg, &secret)
                })?;
            } else {
                save()?;
            }
            if servers.is_some() || use_google {
                // Custom host changed: forget auto-discovered DAV endpoints so they rediscover
                // against the new host (leaving any manual caldav address untouched).
                let _ = self.store.forget_dav_endpoint(account, "caldav");
                let _ = self.store.forget_dav_endpoint(account, "carddav");
                let _ = self.store.forget_dav_endpoint(account, "contacts_failed");
                let _ = self.store.forget_dav_endpoint(account, "contacts-synced");
                info!("account connection changed");
            }
            self.credentials.invalidate(account);
            info!("signed in");
            Ok(())
        }
        .instrument(span)
        .await
    }

    /// Delete the account, its mail cache and its secrets.
    pub fn remove(&self, account: AccountId) -> Result<(), EngineError> {
        let _ = self.store.get_account(account)?;
        // First: a token refresh still running then cannot put a secret back after the delete.
        self.credentials.invalidate(account);
        self.secrets.delete_all(account)?;
        self.store.delete_account(account)?;
        self.credentials.invalidate(account);
        info!(%account, "account removed");
        Ok(())
    }

    async fn obtain(
        &self,
        cfg: &AccountConfig,
        password: Option<Secret>,
    ) -> Result<(Credentials, SecretKind, Secret), EngineError> {
        match cfg.auth {
            AuthKind::Password => {
                let pw = password.ok_or_else(|| EngineError::Invalid("Enter your password.".into()))?;
                Ok((Credentials::Password(pw.expose().to_string()), SecretKind::Password, pw))
            }
            AuthKind::OAuth2 => {
                let tokens = self.authorizer.sign_in(cfg.provider, cfg.email.trim()).await?;
                let refresh = tokens.refresh_token.clone().ok_or_else(|| {
                    EngineError::Auth("the provider did not allow offline access; try signing in again".into())
                })?;
                Ok((
                    Credentials::OAuth2 { access_token: tokens.access_token.clone() },
                    SecretKind::RefreshToken,
                    Secret::new(refresh),
                ))
            }
        }
    }

    async fn verify(&self, cfg: &AccountConfig, creds: &Credentials) -> Result<(), EngineError> {
        let probe = Account { id: AccountId(0), config: cfg.clone() };
        let session = self.backend.connect(&probe, creds).await?;
        session.logout().await;
        self.backend.check_send(&probe, creds).await?;
        info!(host = %cfg.imap.host, "incoming and outgoing login accepted");
        Ok(())
    }
}
