//! Turns an account into something the protocol layer can log in with,
//! refreshing OAuth tokens when they run out.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rustle_domain::{Account, AccountId, AuthKind};
use tracing::{debug, instrument};

use crate::AccountsError;
use crate::oauth::{self, OAuthClients, TokenSet};
use crate::secrets::{SecretKind, SecretStore};

#[derive(Clone, PartialEq, Eq)]
pub enum Credentials {
    Password(String),
    OAuth2 { access_token: String },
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
    /// Forget any cached token, e.g. after the server rejected it.
    fn invalidate(&self, account: AccountId);
}

/// Reads secrets from a [`SecretStore`] and keeps access tokens in memory.
pub struct StoredCredentials {
    secrets: Arc<dyn SecretStore>,
    oauth: OAuthClients,
    cache: Mutex<HashMap<AccountId, TokenSet>>,
}

impl StoredCredentials {
    pub fn new(secrets: Arc<dyn SecretStore>, oauth: OAuthClients) -> Self {
        Self { secrets, oauth, cache: Mutex::new(HashMap::new()) }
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
                if let Some(t) = self.cache.lock().unwrap().get(&account.id)
                    && !t.is_expired()
                {
                    return Ok(Credentials::OAuth2 { access_token: t.access_token.clone() });
                }
                let refresh_token = self
                    .secrets
                    .get(account.id, SecretKind::RefreshToken)?
                    .ok_or(AccountsError::MissingSecret { account: account.id.0, kind: SecretKind::RefreshToken })?;
                let provider = self.oauth.provider(account.config.provider)?;
                let tokens = oauth::refresh(&provider, &refresh_token).await?;
                // Microsoft rotates refresh tokens; keep the newest one.
                if let Some(new_rt) = &tokens.refresh_token
                    && *new_rt != refresh_token
                {
                    self.secrets.set(account.id, SecretKind::RefreshToken, new_rt)?;
                    debug!("refresh token rotated");
                }
                let access_token = tokens.access_token.clone();
                self.cache.lock().unwrap().insert(account.id, tokens);
                Ok(Credentials::OAuth2 { access_token })
            }
        }
    }

    fn invalidate(&self, account: AccountId) {
        self.cache.lock().unwrap().remove(&account);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn debug_never_prints_secret() {
        let s = format!("{:?}", Credentials::Password("hunter2".into()));
        assert!(!s.contains("hunter2"));
    }
}
