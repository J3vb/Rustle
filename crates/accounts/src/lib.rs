//! Account setup: provider presets, secret storage and OAuth2 sign-in.

pub mod authorizer;
pub mod credentials;
pub mod help;
mod long_secret;
pub mod oauth;
pub mod presets;
pub mod secrets;

pub use authorizer::{Authorizer, BrowserAuthorizer, FakeAuthorizer};
pub use credentials::{CredentialSource, Credentials, StoredCredentials};
pub use oauth::{OAuthClients, OAuthError, OAuthProvider, OAuthSource, TokenSet};
pub use presets::preset;
pub use secrets::{KeyringKeySlot, KeyringSecrets, MemorySecrets, SecretKind, SecretStore};

#[derive(Debug, thiserror::Error)]
pub enum AccountsError {
    #[error("secret store: {0}")]
    Secret(String),
    #[error("no {kind:?} stored for account {account}")]
    MissingSecret { account: i64, kind: SecretKind },
    #[error(transparent)]
    OAuth(#[from] OAuthError),
    /// Something the user must set up first; the text says what.
    #[error("{0}")]
    Setup(String),
    /// The saved password belongs to other servers (a server change was cut off).
    #[error("The saved servers changed. Please sign in again.")]
    ServersChanged,
}
