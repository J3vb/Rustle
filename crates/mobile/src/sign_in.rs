//! Gmail and Outlook: signing in through the phone's browser, with the user's own ids.

use rustle_accounts::{OAuthClients, oauth::ClientConfig, preset};
use rustle_domain::{AuthKind, Provider};
use rustle_engine::Command;
use tracing::{info, instrument};

use crate::CoreError;
use crate::mailbox::Mailbox;

#[derive(Clone, Copy, Debug, uniffi::Enum)]
pub enum SignInProvider {
    Google,
    Microsoft,
}

impl SignInProvider {
    fn provider(self) -> Provider {
        match self {
            Self::Google => Provider::Gmail,
            Self::Microsoft => Provider::Microsoft,
        }
    }
}

#[uniffi::export]
impl Mailbox {
    /// Whether the user's own ids for this provider are on the phone.
    pub fn has_sign_in_ids(&self, with: SignInProvider) -> Result<bool, CoreError> {
        let ids = OAuthClients::load(&self.oauth_file).map_err(CoreError::new)?;
        Ok(match with {
            SignInProvider::Google => ids.google.is_some(),
            SignInProvider::Microsoft => ids.microsoft.is_some(),
        })
    }

    /// Keep the user's own ids, as made in docs/oauth-setup.md. An empty secret is none.
    #[instrument(skip(self, client_id, client_secret))]
    pub fn save_sign_in_ids(
        &self,
        with: SignInProvider,
        client_id: String,
        client_secret: Option<String>,
    ) -> Result<(), CoreError> {
        let client_id = client_id.trim().to_string();
        if client_id.is_empty() {
            return Err(CoreError::new("Enter the client id."));
        }
        let client_secret = client_secret.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let client = Some(ClientConfig { client_id, client_secret });
        // A file that cannot be read is replaced.
        let mut ids = OAuthClients::load(&self.oauth_file).unwrap_or_default();
        match with {
            SignInProvider::Google => ids.google = client,
            SignInProvider::Microsoft => ids.microsoft = client,
        }
        ids.save(&self.oauth_file).map_err(CoreError::new)
    }

    /// Add a Gmail or Outlook account: opens the browser and waits until the user signed
    /// in there. Also for an own domain at Google or Microsoft. Returns the account id.
    #[instrument(skip(self, address, name))]
    pub async fn add_signed_in(&self, with: SignInProvider, address: String, name: String) -> Result<i64, CoreError> {
        let address = address.trim();
        if !address.contains('@') {
            return Err(CoreError::new("Enter your mail address."));
        }
        let mut config = preset(with.provider(), address, name.trim());
        config.auth = AuthKind::OAuth2;
        let id = self.set_up(Command::AddAccount { config, password: None }).await?;
        info!(account = %id, "signed in and added");
        Ok(id.0)
    }
}
