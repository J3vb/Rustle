//! SEC-1: an answer Rustle cannot read must not carry the server's bytes (mail subjects,
//! names, addresses) into the error text, which ends up on screen, in the log and in the
//! support bundle.

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use rustle_accounts::Credentials;
use rustle_domain::{Security, ServerConfig};
use rustle_protocol::{ImapConnection, ProtocolError, bounded_xml, smtp};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// Mail text that no error may repeat.
const SUBJECT: &str = "Salary talk: 9000 euro";
const SENDER: &str = "Jan Peeters";

/// A server on this computer: it says `greeting`, then answers each command with what
/// `answer` gives for (tag, command).
async fn serve(greeting: String, answer: impl Fn(&str, &str) -> String + Send + 'static) -> ServerConfig {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        socket.get_mut().write_all(greeting.as_bytes()).await.unwrap();
        let mut line = String::new();
        while socket.read_line(&mut line).await.unwrap_or(0) > 0 {
            let (tag, rest) = line.trim_end().split_once(' ').unwrap_or((line.trim_end(), ""));
            let reply = answer(tag, rest);
            if socket.get_mut().write_all(reply.as_bytes()).await.is_err() {
                break;
            }
            line.clear();
        }
    });
    ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain }
}

fn assert_clean(error: &ProtocolError) {
    for shown in [error.to_string(), format!("{error:?}")] {
        for private in ["Salary", "Peeters", "firma.example"] {
            assert!(!shown.contains(private), "{shown}");
        }
        // The same bytes written as numbers: "Sal".
        assert!(!shown.contains("83, 97, 108"), "{shown}");
        assert!(shown.len() < 400, "{} characters: {shown}", shown.len());
    }
}

fn broken_line() -> String {
    format!(
        "* 1 FETCH (UID 1 FLAGS () ENVELOPE (\"Mon, 1 Dec 2026\" \"{SUBJECT}\" \
         ((\"{SENDER}\" NIL \"jan.peeters\" \"firma.example\")) oops NIL NIL NIL NIL NIL NIL))\r\n"
    )
}

async fn connect(server: &ServerConfig) -> Result<ImapConnection, ProtocolError> {
    ImapConnection::connect(server, "me", &Credentials::Password("pw".into())).await
}

fn normal(tag: &str, command: &str) -> Option<String> {
    let word = command.split(' ').next().unwrap_or_default();
    match word {
        "LOGIN" | "CAPABILITY" => Some(format!("* CAPABILITY IMAP4rev1\r\n{tag} OK done\r\n")),
        "EXAMINE" => Some(format!("* 1 EXISTS\r\n* OK [UIDVALIDITY 1] ok\r\n{tag} OK [READ-ONLY] done\r\n")),
        _ => None,
    }
}

#[tokio::test]
async fn a_fetch_answer_that_cannot_be_read_keeps_the_mail_out_of_the_error() {
    let server = serve("* OK ready\r\n".into(), |tag, command| normal(tag, command).unwrap_or_else(broken_line)).await;
    let mut session = connect(&server).await.unwrap();
    session.examine("INBOX").await.unwrap();
    let error = session.fetch_headers(&[1]).await.unwrap_err();
    assert_clean(&error);
    assert!(error.to_string().contains("Rustle cannot read"), "{error}");
    assert!(error.connection_lost(), "the line is out of step: take a new connection");
}

#[tokio::test]
async fn an_unreadable_answer_to_a_folder_command_keeps_the_mail_out_of_the_error() {
    // `examine` is read by async-imap itself, not by Rustle's own loop.
    let server = serve("* OK ready\r\n".into(), |tag, command| {
        if command.starts_with("EXAMINE") { broken_line() } else { normal(tag, command).unwrap() }
    })
    .await;
    let mut session = connect(&server).await.unwrap();
    assert_clean(&session.examine("INBOX").await.unwrap_err());
}

#[tokio::test]
async fn an_unreadable_greeting_is_not_repeated() {
    let server = serve(broken_line(), |_, _| String::new()).await;
    assert_clean(&connect(&server).await.err().unwrap());
}

#[tokio::test]
async fn an_unreadable_answer_during_login_is_not_repeated() {
    let server = serve("* OK ready\r\n".into(), |_, _| broken_line()).await;
    assert_clean(&connect(&server).await.err().unwrap());
}

#[tokio::test]
async fn an_unreadable_outgoing_server_reply_is_not_repeated() {
    let server = serve(format!("hello {SENDER} about {SUBJECT}\r\n"), |_, _| String::new()).await;
    let error = smtp::check(&server, "me", &Credentials::Password("pw".into())).await.unwrap_err();
    assert_clean(&error);
}

#[test]
fn broken_calendar_xml_does_not_quote_words_from_the_answer() {
    for xml in ["<a>lunch &Peeters; at noon</a>", "<a><Peeters></Salary></a>", "<Peeters:a/>"] {
        let error = bounded_xml::read(xml, 100).map(|_| ()).unwrap_err().to_string();
        assert!(!error.contains("Peeters") && !error.contains("Salary"), "{error}");
        assert!(error.contains("line") || error.contains("1:"), "where it broke is still said: {error}");
    }
}
