//! What a server sent must not ride along in an error. Errors are shown on screen and
//! written to the log and the support bundle, and a read buffer holds mail: subjects,
//! names, addresses. The libraries quote it when they cannot read an answer.

use std::io;

use async_imap::error::{Error as Imap, ParseError};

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
