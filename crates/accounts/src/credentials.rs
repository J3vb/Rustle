//! Turns an account into something the protocol layer can log in with,
//! refreshing OAuth tokens when they run out.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use rustle_domain::{Account, AccountId, AuthKind};
use tracing::{debug, instrument};

use crate::AccountsError;
use crate::oauth::{self, OAuthSource, TokenSet};
use crate::secrets::{SecretKind, SecretStore};

#[derive(Clone, PartialEq, Eq)]
pub enum Credentials {
    Password(String),
    OAuth2 { access_token: String },
}

impl Drop for Credentials {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        match self {
            Credentials::Password(s) | Credentials::OAuth2 { access_token: s } => s.zeroize(),
        }
    }
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Credentials::Password(_) => f.write_str("Password(***)"),
            Credentials::OAuth2 { .. } => f.write_str("OAuth2(***)"),
        }
    }
}

#[async_trait]
pub trait CredentialSource: Send + Sync {
    async fn credentials(&self, account: &Account) -> Result<Credentials, AccountsError>;
    /// Login for the account's calendar server. Usually the same as for mail;
    /// Microsoft needs a separate token for Graph.
    async fn calendar_credentials(&self, account: &Account) -> Result<Credentials, AccountsError> {
        self.credentials(account).await
    }
    /// Forget any cached token, e.g. after the server rejected it.
    fn invalidate(&self, account: AccountId);
}

/// One refresh lock per account: mail and calendar (e.g. Outlook + Microsoft Graph)
/// share one rotating refresh token, so concurrent refreshes must serialize.
type RefreshLocks = Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>;

/// Reads secrets from a [`SecretStore`] and keeps access tokens in memory.
pub struct StoredCredentials {
    secrets: Arc<dyn SecretStore>,
    oauth: OAuthSource,
    cache: Mutex<HashMap<AccountId, TokenSet>>,
    calendar_cache: Mutex<HashMap<AccountId, TokenSet>>,
    refresh_locks: RefreshLocks,
}

impl StoredCredentials {
    pub fn new(secrets: Arc<dyn SecretStore>, oauth: impl Into<OAuthSource>) -> Self {
        Self {
            secrets,
            oauth: oauth.into(),
            cache: Mutex::new(HashMap::new()),
            calendar_cache: Mutex::new(HashMap::new()),
            refresh_locks: Mutex::new(HashMap::new()),
        }
    }

    fn refresh_lock(&self, account: AccountId) -> Arc<tokio::sync::Mutex<()>> {
        self.refresh_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(account)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// A fresh access token for `scopes`, from the stored refresh token.
    async fn oauth_token(&self, account: &Account, calendar: bool) -> Result<String, AccountsError> {
        let cache = if calendar { &self.calendar_cache } else { &self.cache };
        if let Some(t) = cache.lock().unwrap_or_else(PoisonError::into_inner).get(&account.id)
            && !t.is_expired()
        {
            return Ok(t.access_token.clone());
        }
        let lock = self.refresh_lock(account.id);
        let _guard = lock.lock().await;
        if let Some(t) = cache.lock().unwrap_or_else(PoisonError::into_inner).get(&account.id)
            && !t.is_expired()
        {
            return Ok(t.access_token.clone());
        }
        let refresh_token = zeroize::Zeroizing::new(
            self.secrets
                .get(account.id, SecretKind::RefreshToken)?
                .ok_or(AccountsError::MissingSecret { account: account.id.0, kind: SecretKind::RefreshToken })?,
        );
        let provider = self.oauth.clients()?.provider(account.config.provider)?;
        let scopes = if calendar { &provider.calendar_scopes } else { &provider.mail_scopes };
        let tokens = oauth::refresh_with(&provider, &refresh_token, scopes).await?;
        // Microsoft rotates refresh tokens; keep the newest one.
        if let Some(new_rt) = &tokens.refresh_token
            && *new_rt != *refresh_token
        {
            self.secrets.set(account.id, SecretKind::RefreshToken, new_rt)?;
            debug!("refresh token rotated");
        }
        let access_token = tokens.access_token.clone();
        cache.lock().unwrap_or_else(PoisonError::into_inner).insert(account.id, tokens);
        Ok(access_token)
    }
}

#[async_trait]
impl CredentialSource for StoredCredentials {
    #[instrument(skip_all, fields(account = %account.id))]
    async fn credentials(&self, account: &Account) -> Result<Credentials, AccountsError> {
        match account.config.auth {
            AuthKind::Password => {
                let pw = self
                    .secrets
                    .get(account.id, SecretKind::Password)?
                    .ok_or(AccountsError::MissingSecret { account: account.id.0, kind: SecretKind::Password })?;
                Ok(Credentials::Password(pw))
            }
            AuthKind::OAuth2 => {
                let access_token = self.oauth_token(account, false).await?;
                Ok(Credentials::OAuth2 { access_token })
            }
        }
    }

    #[instrument(skip_all, fields(account = %account.id))]
    async fn calendar_credentials(&self, account: &Account) -> Result<Credentials, AccountsError> {
        // Only Microsoft needs a separate calendar (Graph) token.
        if account.config.auth == AuthKind::OAuth2 && account.config.provider == rustle_domain::Provider::Microsoft {
            let access_token = self.oauth_token(account, true).await?;
            return Ok(Credentials::OAuth2 { access_token });
        }
        self.credentials(account).await
    }

    fn invalidate(&self, account: AccountId) {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner).remove(&account);
        self.calendar_cache.lock().unwrap_or_else(PoisonError::into_inner).remove(&account);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oauth::OAuthClients;
    use crate::presets::preset;
    use crate::secrets::MemorySecrets;
    use rustle_domain::Provider;

    fn account(provider: Provider) -> Account {
        Account { id: AccountId(1), config: preset(provider, "me@example.com", "Me") }
    }

    #[tokio::test]
    async fn password_account_reads_secret() {
        let secrets = Arc::new(MemorySecrets::default());
        secrets.set(AccountId(1), SecretKind::Password, "pw").unwrap();
        let src = StoredCredentials::new(secrets, OAuthClients::default());
        let c = src.credentials(&account(Provider::Telenet)).await.unwrap();
        assert_eq!(c, Credentials::Password("pw".into()));
    }

    #[tokio::test]
    async fn missing_password_is_clear_error() {
        let src = StoredCredentials::new(Arc::new(MemorySecrets::default()), OAuthClients::default());
        let err = src.credentials(&account(Provider::Telenet)).await.unwrap_err();
        assert!(matches!(err, AccountsError::MissingSecret { kind: SecretKind::Password, .. }));
    }

    #[tokio::test]
    async fn cached_oauth_token_is_used_without_network() {
        let src = StoredCredentials::new(Arc::new(MemorySecrets::default()), OAuthClients::default());
        src.cache
            .lock()
            .unwrap()
            .insert(AccountId(1), TokenSet { access_token: "cached".into(), refresh_token: None, expires_at: None });
        let c = src.credentials(&account(Provider::Gmail)).await.unwrap();
        assert_eq!(c, Credentials::OAuth2 { access_token: "cached".into() });
        src.invalidate(AccountId(1));
        assert!(src.credentials(&account(Provider::Gmail)).await.is_err());
    }

    #[tokio::test]
    async fn concurrent_oauth_callers_wait_on_refresh_lock_and_reuse_cache() {
        let src = Arc::new(StoredCredentials::new(Arc::new(MemorySecrets::default()), OAuthClients::default()));
        let guard = src.refresh_lock(AccountId(1)).lock_owned().await;
        let waiting = {
            let src = src.clone();
            tokio::spawn(async move { src.credentials(&account(Provider::Gmail)).await })
        };
        let waiting_cal = {
            let src = src.clone();
            tokio::spawn(async move { src.calendar_credentials(&account(Provider::Microsoft)).await })
        };
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished(), "second caller waits while another task holds the refresh lock");
        assert!(!waiting_cal.is_finished(), "calendar refresh shares the account refresh lock");
        src.cache
            .lock()
            .unwrap()
            .insert(AccountId(1), TokenSet { access_token: "fresh".into(), refresh_token: None, expires_at: None });
        src.calendar_cache
            .lock()
            .unwrap()
            .insert(AccountId(1), TokenSet { access_token: "fresh-cal".into(), refresh_token: None, expires_at: None });
        drop(guard);
        let c = waiting.await.unwrap().unwrap();
        assert_eq!(c, Credentials::OAuth2 { access_token: "fresh".into() });
        let cal = waiting_cal.await.unwrap().unwrap();
        assert_eq!(cal, Credentials::OAuth2 { access_token: "fresh-cal".into() });
    }

    #[test]
    fn debug_never_prints_secret() {
        let s = format!("{:?}", Credentials::Password("hunter2".into()));
        assert!(!s.contains("hunter2"));
    }
}
