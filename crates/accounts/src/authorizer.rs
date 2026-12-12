//! Interactive OAuth sign-in behind a trait, so tests can stand in for the browser.

use async_trait::async_trait;
use rustle_domain::Provider;

use crate::AccountsError;
use crate::oauth::{self, OAuthClients, TokenSet};

#[async_trait]
pub trait Authorizer: Send + Sync {
    /// Ask the user to sign in (opens their browser). Returns fresh tokens.
    async fn sign_in(&self, provider: Provider, email: &str) -> Result<TokenSet, AccountsError>;
}

/// The real thing: system browser plus a loopback redirect.
pub struct BrowserAuthorizer {
    clients: OAuthClients,
    /// Where `oauth_clients.toml` is read from, to point the user at it.
    config_path: Option<std::path::PathBuf>,
}

impl BrowserAuthorizer {
    pub fn new(clients: OAuthClients) -> Self {
        Self { clients, config_path: None }
    }

    pub fn with_config_path(mut self, path: std::path::PathBuf) -> Self {
        self.config_path = Some(path);
        self
    }
}

#[async_trait]
impl Authorizer for BrowserAuthorizer {
    async fn sign_in(&self, provider: Provider, email: &str) -> Result<TokenSet, AccountsError> {
        let p = match self.clients.provider(provider) {
            Err(oauth::OAuthError::NotConfigured(name)) => {
                let place = self
                    .config_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "oauth_clients.toml".into());
                return Err(AccountsError::Setup(format!(
                    "{name} sign-in needs a one-time setup first: create {place} as described in docs/oauth-setup.md, then restart Rustle."
                )));
            }
            other => other?,
        };
        tracing::info!(provider = p.name, "opening browser for sign-in");
        Ok(oauth::authorize_interactive(&p, email).await?)
    }
}

/// For tests and demo mode: signs in instantly, or refuses.
pub struct FakeAuthorizer {
    pub refuse: bool,
}

#[async_trait]
impl Authorizer for FakeAuthorizer {
    async fn sign_in(&self, _provider: Provider, _email: &str) -> Result<TokenSet, AccountsError> {
        if self.refuse {
            return Err(oauth::OAuthError::Denied("user closed the sign-in page".into()).into());
        }
        Ok(TokenSet {
            access_token: "fake-access".into(),
            refresh_token: Some("fake-refresh".into()),
            expires_at: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_setup_says_where_the_file_goes() {
        let a = BrowserAuthorizer::new(OAuthClients::default())
            .with_config_path("C:/Users/me/rustle/oauth_clients.toml".into());
        let err = a.sign_in(Provider::Gmail, "me@gmail.com").await.unwrap_err().to_string();
        assert!(err.contains("C:/Users/me/rustle/oauth_clients.toml"), "{err}");
        assert!(err.contains("docs/oauth-setup.md"), "{err}");
    }
}
