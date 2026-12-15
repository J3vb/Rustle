//! Talking to mail servers: IMAP for reading, SMTP for sending.

pub mod caldav;
pub mod contacts;
pub mod graph;
pub mod headers;
pub mod imap;
pub mod mime;
pub mod original;
pub mod people;
mod rows;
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

    /// The server did not understand us (BAD: it may be in another state than we think, as
    /// a session that went stale), or its answer could not be read (part of it may still
    /// be on the line). Either way the connection should not be used again. A plain NO to
    /// a request is not this.
    pub fn out_of_step(&self) -> bool {
        use async_imap::error::Error as Imap;
        matches!(self, ProtocolError::Imap(Imap::Bad(_) | Imap::Parse(_)))
    }

    /// The server does not know the question (BAD). For a question a server may not have,
    /// that is an answer, and the connection is fine.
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
    fn a_no_keeps_the_connection_a_bad_or_a_broken_line_does_not() {
        use async_imap::error::Error as Imap;
        let no = ProtocolError::Imap(Imap::No("no such folder".into()));
        assert!(!no.connection_lost() && !no.out_of_step());
        let bad = ProtocolError::Imap(Imap::Bad("User is authenticated but not connected".into()));
        assert!(!bad.connection_lost() && bad.out_of_step() && bad.not_understood());
        let cut = ProtocolError::Imap(Imap::ConnectionLost);
        assert!(cut.connection_lost() && !cut.out_of_step());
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
