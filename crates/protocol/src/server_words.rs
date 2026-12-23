//! What a server sent must not ride along in an error. Errors are shown on screen and
//! written to the log and the support bundle, and a read buffer holds mail: subjects,
//! names, addresses. The libraries quote it when they cannot read an answer.

use std::io;

use async_imap::error::{Error as Imap, ParseError};
use rustle_domain::ServerConfig;

use crate::ProtocolError;

/// What is said instead of the bytes that could not be read.
const UNREADABLE: &str = "the server sent an answer Rustle cannot read";

/// An error from reading the IMAP line. async-imap builds "… during parsing of
/// <the whole read buffer>", and repeats a server's words when it refuses IDLE.
pub(crate) fn imap_io(e: io::Error) -> io::Error {
    if e.to_string().contains(" during parsing of ") {
        io::Error::new(e.kind(), UNREADABLE)
    } else if e.kind() == io::ErrorKind::ConnectionRefused && e.get_ref().is_some() {
        io::Error::new(e.kind(), "the server would not wait for new mail")
    } else {
        e
    }
}

/// The same for every async-imap error. NO and BAD keep the server's own words, which the
/// user needs to see; the log mask blanks those.
pub(crate) fn imap(e: Imap) -> Imap {
    match e {
        Imap::Io(e) => Imap::Io(imap_io(e)),
        Imap::Parse(e) => Imap::Parse(match e {
            ParseError::Invalid(_) => ParseError::Invalid(Vec::new()),
            ParseError::Unexpected(_) => ParseError::Unexpected(UNREADABLE.into()),
            ParseError::Authentication(_, cause) => ParseError::Authentication(UNREADABLE.into(), cause),
            ParseError::DataNotUtf8(_, cause) => ParseError::DataNotUtf8(Vec::new(), cause),
            // Names a kind of answer, from async-imap's own code.
            other @ ParseError::ExpectedResponseNotFound(_) => other,
        }),
        other => other,
    }
}

/// How a refused login starts when the server's own state is the reason: the codes of
/// RFC 5530, as async-imap writes them after imap-proto (which knows none of these).
const BUSY_CODES: [&str; 3] = ["info: some(\"[unavailable]", "info: some(\"[limit]", "info: some(\"[inuse]"];

/// The same without a code, in the words of Gmail, Outlook and other large servers.
const BUSY_WORDS: [&str; 5] = [
    "too many simultaneous connections",
    "too many connections",
    "exceeded command or bandwidth limits",
    "server busy",
    "server unavailable",
];

/// What went wrong at IMAP login. Only a "no" from the server means the password or
/// token is wrong. A dropped or silent connection is a network problem, and so is a "no"
/// that says the server cannot take us now: neither is a reason to sign in again.
pub(crate) fn login(e: Imap, server: &ServerConfig) -> ProtocolError {
    let (Imap::No(said) | Imap::Bad(said)) = &e else { return e.into() };
    let said = said.to_ascii_lowercase();
    if BUSY_CODES.iter().chain(&BUSY_WORDS).any(|sign| said.contains(sign)) {
        tracing::warn!("the server does not take a login now (busy or too many connections)");
        // In Rustle's own words: the server's can hold an address.
        let why = "the server is busy or has too many connections, try again later";
        return ProtocolError::Connect {
            host: server.host.clone(),
            port: server.port,
            source: io::Error::new(io::ErrorKind::ResourceBusy, why),
        };
    }
    ProtocolError::Auth(e.to_string())
}

/// The text of an outgoing-server error. lettre quotes a reply line it cannot read
/// ("error Tag at: <line>"). A refusal the server worded itself stays.
pub(crate) fn smtp(e: &lettre::transport::smtp::Error) -> String {
    let text = e.to_string();
    if e.is_response() && text.contains(" at: ") { format!("response error: {UNREADABLE}") } else { text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_errors_that_quote_the_server_are_reworded() {
        let idle = io::Error::new(io::ErrorKind::ConnectionRefused, "no IDLE in Secret Plans");
        assert_eq!(imap_io(idle).to_string(), "the server would not wait for new mail");
        let slow = io::Error::new(io::ErrorKind::TimedOut, "the server did not answer");
        assert_eq!(imap_io(slow).to_string(), "the server did not answer");
        let auth = imap(Imap::Parse(ParseError::Authentication("Secret".into(), None)));
        assert!(!format!("{auth} {auth:?}").contains("Secret"));
        let bytes = imap(Imap::Parse(ParseError::Invalid(b"Secret".to_vec())));
        assert!(!format!("{bytes:?}").contains("83, 101"), "{bytes:?}");
    }
}
