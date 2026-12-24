//! Interactive OAuth sign-in behind a trait, so tests can stand in for the browser.

use async_trait::async_trait;
use rustle_domain::Provider;

use crate::AccountsError;
use crate::oauth::{self, OAuthSource, OpenBrowser, TokenSet};

#[async_trait]
pub trait Authorizer: Send + Sync {
    /// Ask the user to sign in (opens their browser). Returns fresh tokens.
    async fn sign_in(&self, provider: Provider, email: &str) -> Result<TokenSet, AccountsError>;
}

/// The real thing: a browser plus a loopback redirect.
pub struct BrowserAuthorizer {
    source: OAuthSource,
    browser: OpenBrowser,
}

impl BrowserAuthorizer {
    pub fn new(source: impl Into<OAuthSource>) -> Self {
        Self { source: source.into(), browser: oauth::system_browser() }
    }

    /// Another way to show the sign-in page, for a phone.
    pub fn with_browser(mut self, browser: OpenBrowser) -> Self {
        self.browser = browser;
        self
    }
}

/// What to say when a provider has no client id yet.
fn setup_needed(name: &str, file: Option<&std::path::Path>) -> String {
    let place = file.map_or_else(|| "oauth_clients.toml".into(), |p| p.display().to_string());
    format!(
        "{name} sign-in needs your own app registration first. Rustle comes without one. Make it as \
         docs/oauth-setup.md says, then put its ids in Settings > Accounts and folders > Gmail and Outlook \
         sign-in, or in {place}."
    )
}

#[async_trait]
impl Authorizer for BrowserAuthorizer {
    async fn sign_in(&self, provider: Provider, email: &str) -> Result<TokenSet, AccountsError> {
        let p = match self.source.clients()?.provider(provider) {
            Err(oauth::OAuthError::NotConfigured(name)) => {
                tracing::info!(provider = name, "sign-in asked, but no own client id is set");
                return Err(AccountsError::Setup(setup_needed(name, self.source.file())));
            }
            other => other?,
        };
        tracing::info!(provider = p.name, "opening browser for sign-in");
        Ok(oauth::authorize_interactive(&p, email, &self.browser).await?)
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
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("oauth_clients.toml");
        let a = BrowserAuthorizer::new(OAuthSource::File(file.clone()));
        let err = a.sign_in(Provider::Gmail, "me@gmail.com").await.unwrap_err().to_string();
        assert!(err.contains(&file.display().to_string()), "{err}");
        assert!(err.contains("docs/oauth-setup.md"), "{err}");
        assert!(err.contains("Settings > Accounts and folders"), "{err}");
        assert!(!err.contains("restart"), "a saved id counts at once: {err}");
    }
}
