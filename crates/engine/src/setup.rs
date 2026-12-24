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
mod moved;
mod password;
pub use attempt::SetupAttempt;
pub use moved::keep_moved_account;

pub const ACCOUNT_REMOVAL_WARNING: &str =
    "Removal permanently deletes local drafts and all Outbox mail, including scheduled messages.";

/// Where calendars and contacts were found for an account's servers (`dav_endpoints` kinds).
const FOUND_ENDPOINTS: [&str; 4] = ["caldav", "carddav", "contacts_failed", "contacts-synced"];

/// Does a calendar address the user typed stay when the account moves from `old` to `new`?
///
/// That address gets the account's password. After a move to another mail server it only
/// stays when the new servers would trust its host anyway (the same provider under another
/// name): the new password must not go to the old provider. Another port, security or
/// outgoing server keeps it.
pub fn calendar_address_stays(old: &AccountConfig, new: &AccountConfig, typed: &str) -> bool {
    let name = |host: &str| host.trim().trim_end_matches('.').to_ascii_lowercase();
    if name(&old.imap.host) == name(&new.imap.host) {
        return true;
    }
    let trusted = crate::calendar::trusted_hosts(&Account { id: AccountId(0), config: new.clone() });
    reqwest::Url::parse(typed)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .is_some_and(|host| rustle_protocol::caldav::host_is_trusted(&host, &trusted))
}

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
    // The token of a browser sign-in opens the whole Google or Microsoft account. It only
    // goes to that company's own servers, never to a server someone typed.
    if cfg.auth == AuthKind::OAuth2 {
        let known = rustle_accounts::preset(cfg.provider, email, "");
        let same = |typed: &ServerConfig, own: &ServerConfig| {
            typed.host.trim().trim_end_matches('.').eq_ignore_ascii_case(&own.host)
        };
        if known.auth != AuthKind::OAuth2 || !same(&cfg.imap, &known.imap) || !same(&cfg.smtp, &known.smtp) {
            return Err("Signing in through the browser only works with the provider's own servers \
                        (Gmail or Outlook). For another server, use a password."
                .into());
        }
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
            let (creds, secret) = self.obtain(&cfg, password).await?;
            self.verify(&cfg, &creds).await?;

            attempt.commit()?;
            // A restored database can assign an id still present in the keyring or token cache.
            // Replace the credential under the writer lock before publishing any account.
            let id = self
                .store
                .insert_account_once_with(&cfg, |id| {
                    self.credentials.invalidate(id);
                    password::stage(self.secrets, id, &cfg, &secret)
                })?
                .ok_or_else(duplicate)?;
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
            let (creds, secret) = self.obtain(&cfg, password).await?;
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
            let save = || password::stage(self.secrets, account, &cfg, &secret);
            if use_google {
                self.store.enable_google_with(account, &existing.config, save)?;
                if let Err(e) = self.secrets.delete(account, SecretKind::Password) {
                    warn!(error = %e, "could not remove the old Gmail app password");
                }
            } else {
                // A credential-only sign-in also checks the row and advances its revision under the lock.
                // Where calendars and contacts were found goes in the same step as the servers.
                let typed = crate::calendar::calendar_address(self.store, account)?;
                let typed_goes = servers.is_some()
                    && typed.as_deref().is_some_and(|t| !calendar_address_stays(&existing.config, &cfg, t));
                let mut forget = if servers.is_some() { FOUND_ENDPOINTS.to_vec() } else { Vec::new() };
                if typed_goes {
                    forget.push(crate::calendar::CALDAV_MANUAL);
                }
                self.store.set_servers_with(account, &existing.config, &cfg.imap, &cfg.smtp, &forget, save)?;
                if typed_goes {
                    // Like clearing the address by hand: its calendars go too.
                    if let Err(e) = self.store.remove_calendars_except(account, &[]) {
                        warn!(error = %e, "could not remove the calendars of the old calendar address");
                    }
                    info!("the calendar address typed for the old mail server was cleared");
                }
            }
            if use_google {
                for kind in FOUND_ENDPOINTS {
                    let _ = self.store.forget_dav_endpoint(account, kind);
                }
            }
            if servers.is_some() || use_google {
                info!("account connection changed");
            }
            self.credentials.invalidate(account);
            info!("signed in");
            Ok(())
        }
        .instrument(span)
        .await
    }

    /// Delete the account, its mail cache and its secrets after confirmation in the app.
    pub fn remove(&self, account: AccountId) -> Result<(), EngineError> {
        self.remove_with_confirmation(account, || Ok(()))
    }

    /// If there is local mail to lose, check for explicit consent before changing anything.
    /// The callback runs under the writer lock and must not prompt or re-enter the store.
    pub fn remove_with_confirmation(
        &self,
        account: AccountId,
        confirm_loss: impl FnOnce() -> Result<(), EngineError>,
    ) -> Result<(), EngineError> {
        let existing = self.store.get_account(account)?;
        self.store.delete_account_after_check(account, &existing.config, confirm_loss, || {
            // Stop a pending token refresh before touching the keyring.
            self.credentials.invalidate(account);
            password::stage_removal(self.secrets, account)
        })?;
        self.credentials.invalidate(account);
        info!(%account, "account removed");
        Ok(())
    }

    async fn obtain(
        &self,
        cfg: &AccountConfig,
        password: Option<Secret>,
    ) -> Result<(Credentials, Secret), EngineError> {
        match cfg.auth {
            AuthKind::Password => {
                let pw = password.ok_or_else(|| EngineError::Invalid("Enter your password.".into()))?;
                Ok((Credentials::Password(pw.expose().to_string()), pw))
            }
            AuthKind::OAuth2 => {
                let tokens = self.authorizer.sign_in(cfg.provider, cfg.email.trim()).await?;
                let refresh = tokens.refresh_token.clone().ok_or_else(|| {
                    EngineError::Auth("the provider did not allow offline access; try signing in again".into())
                })?;
                Ok((Credentials::OAuth2 { access_token: tokens.access_token.clone() }, Secret::new(refresh)))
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
