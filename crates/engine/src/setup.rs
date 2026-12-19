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
        let span = info_span!("add_account", provider = cfg.provider.as_str(), auth = ?cfg.auth);
        async {
            validate(&cfg, password.as_ref()).map_err(EngineError::Invalid)?;
            let wanted = cfg.email.trim().to_lowercase();
            if self.store.list_accounts()?.iter().any(|a| a.config.email.to_lowercase() == wanted) {
                return Err(EngineError::Invalid(format!("{} is already added.", cfg.email.trim())));
            }
            let (creds, kind, secret) = self.obtain(&cfg, password).await?;
            self.verify(&cfg, &creds).await?;

            let id = self.store.insert_account(&cfg)?;
            if let Err(e) = self.secrets.set(id, kind, secret.expose()) {
                warn!(error = %e, "could not save secret; account not added");
                self.store.delete_account(id)?;
                return Err(e.into());
            }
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
        self.sign_in_inner(account, password, servers, None).await
    }

    /// Like [`Self::sign_in`], holding `commit_lock` around the final DB + secret commit so a
    /// concurrent account removal cannot delete the row between `get_account` and `secrets.set`.
    pub(crate) async fn sign_in_serialized(
        &self,
        account: AccountId,
        password: Option<Secret>,
        servers: Option<(ServerConfig, ServerConfig)>,
        commit_lock: &tokio::sync::Mutex<()>,
    ) -> Result<(), EngineError> {
        self.sign_in_inner(account, password, servers, Some(commit_lock)).await
    }

    async fn sign_in_inner(
        &self,
        account: AccountId,
        password: Option<Secret>,
        servers: Option<(ServerConfig, ServerConfig)>,
        commit_lock: Option<&tokio::sync::Mutex<()>>,
    ) -> Result<(), EngineError> {
        let span = info_span!("sign_in", %account, new_servers = servers.is_some());
        async {
            let mut cfg = self.store.get_account(account)?.config;
            let (old_imap, old_smtp) = (cfg.imap.clone(), cfg.smtp.clone());
            if cfg.auth == AuthKind::Password && password.as_ref().is_none_or(|p| p.expose().is_empty()) {
                return Err(EngineError::Invalid("Enter your password.".into()));
            }
            if let Some((imap, smtp)) = &servers {
                if cfg.provider != Provider::Custom || cfg.auth != AuthKind::Password {
                    return Err(EngineError::Invalid("The servers of this account are set by its provider.".into()));
                }
                cfg.imap = imap.clone();
                cfg.smtp = smtp.clone();
                validate(&cfg, password.as_ref()).map_err(EngineError::Invalid)?;
            }
            let (creds, kind, secret) = self.obtain(&cfg, password).await?;
            self.verify(&cfg, &creds).await?;
            if servers.is_some() {
                // The password goes to the outgoing server at each send: it must take it now.
                let probe = Account { id: account, config: cfg.clone() };
                self.backend.check_send(&probe, &creds).await?;
            }
            let _guard = match commit_lock {
                Some(lock) => Some(lock.lock().await),
                None => None,
            };
            // Servers and password change together: the new password never sits with the
            // old servers, nor the new servers with the old password.
            // Re-verify the account still exists under `commit_lock` so a concurrent removal
            // never leaves an orphaned secret in the OS credential store.
            self.store.get_account(account)?;
            if servers.is_some() {
                self.store.set_servers(account, &cfg.imap, &cfg.smtp)?;
            }
            // First: a token refresh still running then cannot write an older token over this one.
            self.credentials.invalidate(account);
            if let Err(e) = self.secrets.set(account, kind, secret.expose()) {
                if servers.is_some() {
                    warn!(error = %e, "could not save the password; the old servers stay");
                    self.store.set_servers(account, &old_imap, &old_smtp)?;
                }
                return Err(e.into());
            }
            if servers.is_some() {
                // Custom host changed: forget auto-discovered DAV endpoints so they rediscover
                // against the new host (leaving any manual caldav address untouched).
                let _ = self.store.forget_dav_endpoint(account, "caldav");
                let _ = self.store.forget_dav_endpoint(account, "carddav");
                let _ = self.store.forget_dav_endpoint(account, "contacts_failed");
                info!("servers changed");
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
        info!(host = %cfg.imap.host, "login accepted");
        Ok(())
    }
}
