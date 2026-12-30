//! Talking to mail servers: IMAP for reading, SMTP for sending.

mod answer;
mod bounded;
pub mod bounded_xml;
mod brands;
pub mod caldav;
mod charset;
pub mod compose;
pub mod contacts;
pub mod graph;
pub mod headers;
pub mod imap;
pub mod linktip;
pub mod mime;
pub mod net;
pub mod original;
pub mod people;
pub mod quoting;
pub mod raster;
pub mod rich;
mod rows;
pub mod safelink;
pub mod scam;
mod server_words;
pub mod smtp;
mod timeout;
mod tls;
pub mod uidset;
pub mod unsubscribe;

pub use imap::{IdleEnd, ImapConnection, RemoteFolder, RemoteFolderStatus};

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("could not connect to {host}:{port}: {source}")]
    Connect { host: String, port: u16, source: std::io::Error },
    #[error("TLS: {0}")]
    Tls(String),
    #[error("login failed: {0}")]
    Auth(String),
    /// Made with `?` / `into()`, which takes quoted server bytes out first.
    #[error("IMAP: {0}")]
    Imap(#[source] async_imap::error::Error),
    /// UID COPY succeeded but removing the source did not. A retry would copy it twice.
    #[error("Mail copied. Could not remove the original ({0}). Check both folders.")]
    Copied(String),
    #[error("SMTP: {0}")]
    Smtp(String),
    /// The mail server said no to this message for good (wrong recipient, too
    /// big, not allowed): sending it again as it is will not help.
    #[error("the mail server refused the message: {0}")]
    Rejected(String),
    /// Sending timed out or dropped after handing the mail to the server: it may already
    /// have gone out, so automatic retries stop to prevent duplicate delivery.
    #[error("delivery could not be confirmed ({0}); check Sent before trying again")]
    SendUncertain(String),
    #[error("not supported: {0}")]
    Unsupported(&'static str),
    #[error("calendar server: {0}")]
    Http(String),
    #[error("calendar server answered HTTP {0}")]
    HttpStatus(u16),
    #[error("timed out after {0}s")]
    Timeout(u64),
}

impl From<async_imap::error::Error> for ProtocolError {
    fn from(e: async_imap::error::Error) -> Self {
        ProtocolError::Imap(server_words::imap(e))
    }
}

/// A server said "403 Forbidden". The answer says why; this turns it into an
/// error in Rustle's own fixed words (the server's text is never passed on).
/// A switched-off API is not a login problem: signing in again does not help.
pub(crate) fn forbidden(who: &str, body: &str) -> ProtocolError {
    let b = body.to_ascii_lowercase();
    let has = |marks: &[&str]| marks.iter().any(|m| b.contains(m));
    if has(&["service_disabled", "accessnotconfigured", "has not been used in project", "or it is disabled"]) {
        ProtocolError::Http(format!("{who} said 403: the API is switched off"))
    } else if has(&[
        "scope_insufficient",
        "insufficientpermissions",
        "insufficient authentication scopes",
        "insufficient permission",
        "erroraccessdenied",
        "access is denied",
    ]) {
        ProtocolError::Auth(format!("{who} said 403: a permission is missing"))
    } else {
        ProtocolError::Auth(format!("{who} said 403"))
    }
}

impl ProtocolError {
    /// The connection itself is gone (cut off, timed out): only a new one helps.
    /// A plain "no" from the server is not this.
    pub fn connection_lost(&self) -> bool {
        use async_imap::error::Error as Imap;
        matches!(
            self,
            ProtocolError::Connect { .. }
                | ProtocolError::Tls(_)
                | ProtocolError::Timeout(_)
                | ProtocolError::Imap(Imap::Io(_) | Imap::ConnectionLost)
        )
    }

    /// An answer that could not be read. Part of it may still be on the line, so the
    /// connection is out of step and should not be used again.
    pub fn half_read(&self) -> bool {
        matches!(self, ProtocolError::Imap(async_imap::error::Error::Parse(_)))
    }

    /// The server did not understand the command (BAD). Mostly that is about the command,
    /// and the connection is fine. A session that went stale on the server answers every
    /// command like this, so a connection that keeps getting it is not kept.
    pub fn not_understood(&self) -> bool {
        matches!(self, ProtocolError::Imap(async_imap::error::Error::Bad(_)))
    }

    /// Auth failures are worth surfacing differently: the user has to act.
    pub fn is_auth(&self) -> bool {
        matches!(self, ProtocolError::Auth(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review: which errors mean "take a new connection".
    #[test]
    fn a_no_a_bad_and_a_broken_line_are_told_apart() {
        use async_imap::error::Error as Imap;
        let no = ProtocolError::Imap(Imap::No("no such folder".into()));
        assert!(!no.connection_lost() && !no.half_read() && !no.not_understood());
        let bad = ProtocolError::Imap(Imap::Bad("User is authenticated but not connected".into()));
        assert!(!bad.connection_lost() && !bad.half_read() && bad.not_understood());
        let cut = ProtocolError::Imap(Imap::ConnectionLost);
        assert!(cut.connection_lost() && !cut.not_understood());
        let slow = ProtocolError::Imap(Imap::Io(std::io::Error::from(std::io::ErrorKind::TimedOut)));
        assert!(slow.connection_lost());
    }

    /// A switched-off API was reported as "sign in again", which cannot fix it.
    #[test]
    fn a_403_says_why_in_rustles_own_words() {
        let off = forbidden(
            "Google contacts",
            r#"{"error":{"code":403,"message":"People API has not been used in project 123 before or it is disabled.","status":"PERMISSION_DENIED","details":[{"reason":"SERVICE_DISABLED"}]}}"#,
        );
        assert!(!off.is_auth(), "signing in again does not switch an API on");
        assert_eq!(off.to_string(), "calendar server: Google contacts said 403: the API is switched off");

        let scope = forbidden(
            "calendar server",
            r#"{"error":{"status":"PERMISSION_DENIED","message":"Request had insufficient authentication scopes.","details":[{"reason":"ACCESS_TOKEN_SCOPE_INSUFFICIENT"}]}}"#,
        );
        assert!(scope.is_auth());
        assert_eq!(scope.to_string(), "login failed: calendar server said 403: a permission is missing");

        let graph =
            forbidden("Microsoft Graph", r#"{"error":{"code":"ErrorAccessDenied","message":"Access is denied."}}"#);
        assert_eq!(graph.to_string(), "login failed: Microsoft Graph said 403: a permission is missing");

        let other = forbidden("Microsoft Graph", "<html>private text from the server</html>");
        assert!(other.is_auth());
        assert_eq!(other.to_string(), "login failed: Microsoft Graph said 403", "the server's text is not passed on");
    }
}
