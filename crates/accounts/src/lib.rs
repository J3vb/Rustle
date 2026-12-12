//! Account setup: provider presets, secret storage and OAuth2 sign-in.

pub mod credentials;
pub mod oauth;
pub mod presets;
pub mod secrets;

pub use credentials::{CredentialSource, Credentials, StoredCredentials};
pub use oauth::{OAuthClients, OAuthError, OAuthProvider, TokenSet};
pub use presets::preset;
pub use secrets::{KeyringSecrets, MemorySecrets, SecretKind, SecretStore};

#[derive(Debug, thiserror::Error)]
pub enum AccountsError {
    #[error("secret store: {0}")]
    Secret(String),
    #[error("no {kind:?} stored for account {account}")]
    MissingSecret { account: i64, kind: SecretKind },
    #[error(transparent)]
    OAuth(#[from] OAuthError),
}
