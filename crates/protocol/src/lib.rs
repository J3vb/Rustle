//! Talking to mail servers: IMAP for reading, SMTP for sending.

pub mod caldav;
pub mod contacts;
pub mod graph;
pub mod headers;
pub mod imap;
pub mod mime;
pub mod people;
pub mod smtp;
mod timeout;
mod tls;
pub mod uidset;

pub use imap::{IdleEnd, ImapConnection, RemoteFolder, RemoteFolderStatus};

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("could not connect to {host}:{port}: {source}")]
    Connect { host: String, port: u16, source: std::io::Error },
    #[error("TLS: {0}")]
    Tls(String),
    #[error("login failed: {0}")]
    Auth(String),
    #[error("IMAP: {0}")]
    Imap(#[from] async_imap::error::Error),
    #[error("SMTP: {0}")]
    Smtp(String),
    /// The mail server said no to this message for good (wrong recipient, too
    /// big, not allowed): sending it again as it is will not help.
    #[error("the mail server refused the message: {0}")]
    Rejected(String),
    #[error("not supported: {0}")]
    Unsupported(&'static str),
    #[error("calendar server: {0}")]
    Http(String),
    #[error("calendar server answered HTTP {0}")]
    HttpStatus(u16),
    #[error("timed out after {0}s")]
    Timeout(u64),
}

impl ProtocolError {
    /// Auth failures are worth surfacing differently: the user has to act.
    pub fn is_auth(&self) -> bool {
        matches!(self, ProtocolError::Auth(_))
    }
}
