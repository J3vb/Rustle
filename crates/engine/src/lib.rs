//! The background side of Rustle: keeps the local store in step with the servers.
//!
//! The UI never talks to a server directly. It sends [`Command`]s to the engine
//! and listens for [`Event`]s, and reads mail from its own [`rustle_storage::Store`].

pub mod actions;
pub mod backend;
pub mod calendar;
pub mod contacts;
#[expect(clippy::unwrap_used, reason = "test double and offline demo: a panic is the failure message")]
pub mod fake;
pub mod images;
pub mod leaving;
pub mod outbox;
pub mod rules;
mod runtime;
pub mod search;
pub mod server_drafts;
pub mod setup;
pub mod sync;
#[cfg(test)]
mod test_server;
pub mod unsubscribe;
pub mod update;
pub mod watch;
pub mod webcal;

pub use actions::{
    BulkFlagReport, FlagChange, FolderEdit, MAX_ATTACHMENTS, SessionPool, StartedBulkFlags, StartedFlags,
};
pub use backend::{ImapBackend, MailBackend, MailSession};
pub use calendar::EventDraft;
pub use leaving::Leaving;
pub use outbox::OutboxOptions;
pub use rules::RuleTrouble;
pub use runtime::{
    Command, Engine, EngineConfig, EngineHandle, Event, Kept, PhonePick, PhoneStep, Skipped, UPDATES_OFF,
};
pub use rustle_transfer::TransferError;
pub use sync::{OlderReport, SyncOptions, SyncReport, load_older, sync_account};
pub use watch::WatchOptions;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Store(#[from] rustle_storage::StoreError),
    #[error(transparent)]
    Accounts(#[from] rustle_accounts::AccountsError),
    #[error("sign-in rejected: {0}")]
    Auth(String),
    #[error("server: {0}")]
    Server(String),
    /// The connection is gone (or half read): it is not used again, and the same thing on a
    /// new connection may work.
    #[error("server: {0}")]
    Lost(String),
    /// The server did not understand a command (BAD). The connection is kept, but one that
    /// keeps answering like this is replaced: a session can go stale on the server.
    #[error("server: {0}")]
    NotUnderstood(String),
    /// The destination already received a copy. Do not retry the move.
    #[error("{0}")]
    Copied(String),
    /// Something the user can correct in the form.
    #[error("{0}")]
    Invalid(String),
    /// Sending timed out or dropped after handing the message to the SMTP server;
    /// automatic retries stop so the user can check Sent and avoid duplicate delivery.
    #[error("{0}")]
    SendUncertain(String),
}

impl From<rustle_protocol::ProtocolError> for EngineError {
    fn from(e: rustle_protocol::ProtocolError) -> Self {
        match e {
            e if e.is_auth() => EngineError::Auth(e.to_string()),
            // Trying again will not help: the user has to change the message.
            rustle_protocol::ProtocolError::Rejected(_) => EngineError::Invalid(e.to_string()),
            rustle_protocol::ProtocolError::Copied(_) => EngineError::Copied(e.to_string()),
            rustle_protocol::ProtocolError::SendUncertain(_) => EngineError::SendUncertain(e.to_string()),
            e if e.connection_lost() || e.half_read() => EngineError::Lost(e.to_string()),
            e if e.not_understood() => EngineError::NotUnderstood(e.to_string()),
            e => EngineError::Server(e.to_string()),
        }
    }
}

impl EngineError {
    /// The same error, now known to be a connection that is gone.
    pub(crate) fn into_lost(self) -> Self {
        match self {
            EngineError::Server(text) | EngineError::NotUnderstood(text) => EngineError::Lost(text),
            other => EngineError::Lost(other.to_string()),
        }
    }

    /// The connection is gone or cannot be trusted: a new one is needed. A plain no from the
    /// server is not this.
    pub fn connection_lost(&self) -> bool {
        matches!(self, EngineError::Lost(_))
    }

    pub(crate) fn move_may_have_applied(&self) -> bool {
        self.connection_lost() || matches!(self, EngineError::Copied(_))
    }

    /// The words for the log. What the user can correct is told on screen only: it can name
    /// a picked file or an address.
    pub(crate) fn for_log(&self) -> String {
        match self {
            EngineError::Invalid(_) => "not accepted, the reason is shown on screen".into(),
            other => other.to_string(),
        }
    }

    /// The same kind of error, for a second step that ends because of the first.
    pub(crate) fn clone_reason(&self) -> Self {
        match self {
            EngineError::Auth(t) => EngineError::Auth(t.clone()),
            EngineError::Server(t) => EngineError::Server(t.clone()),
            EngineError::Lost(t) => EngineError::Lost(t.clone()),
            EngineError::NotUnderstood(t) => EngineError::NotUnderstood(t.clone()),
            EngineError::Invalid(t) => EngineError::Invalid(t.clone()),
            EngineError::Copied(t) => EngineError::Copied(t.clone()),
            EngineError::SendUncertain(t) => EngineError::SendUncertain(t.clone()),
            // These cannot be copied: the same words, as a sign-in problem where that is
            // what it is, so whoever asks for a new sign-in sees every copy.
            other if other.needs_sign_in() => EngineError::Auth(other.to_string()),
            other => EngineError::Invalid(other.to_string()),
        }
    }

    pub fn is_auth(&self) -> bool {
        matches!(self, EngineError::Auth(_))
    }

    /// True when only signing in again (or typing the password again) can fix it:
    /// the server refused the login, the secret is gone, or the OAuth sign-in expired.
    pub fn needs_sign_in(&self) -> bool {
        use rustle_accounts::AccountsError;
        use rustle_accounts::oauth::OAuthError;
        self.is_auth()
            || matches!(
                self,
                EngineError::Accounts(
                    AccountsError::MissingSecret { .. }
                        | AccountsError::ServersChanged
                        | AccountsError::OAuth(OAuthError::Expired(_))
                )
            )
    }
}
