//! Sending mail over SMTP.

use lettre::message::{Mailbox, header::ContentType};
use lettre::transport::smtp::authentication::{Credentials as SmtpCreds, Mechanism};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use rustle_accounts::Credentials;
use rustle_domain::{Security, ServerConfig};
use tracing::{info, instrument};

use crate::ProtocolError;

pub use lettre::Message as OutgoingMessage;

pub struct Draft<'a> {
    pub from: &'a str,
    pub to: &'a [&'a str],
    pub subject: &'a str,
    pub body: &'a str,
}

/// Build a plain-text message.
pub fn build(d: &Draft<'_>) -> Result<Message, ProtocolError> {
    let parse = |s: &str| s.parse::<Mailbox>().map_err(|e| ProtocolError::Smtp(format!("bad address {s}: {e}")));
    let mut b = Message::builder().from(parse(d.from)?).subject(d.subject);
    for to in d.to {
        b = b.to(parse(to)?);
    }
    b.header(ContentType::TEXT_PLAIN).body(d.body.to_string()).map_err(|e| ProtocolError::Smtp(e.to_string()))
}

fn transport(
    server: &ServerConfig,
    username: &str,
    creds: &Credentials,
) -> Result<AsyncSmtpTransport<Tokio1Executor>, ProtocolError> {
    let err = |e: lettre::transport::smtp::Error| ProtocolError::Smtp(e.to_string());
    let builder = match server.security {
        Security::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(&server.host).map_err(err)?,
        Security::StartTls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&server.host).map_err(err)?,
        Security::Plain => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&server.host),
    };
    let (secret, mechanisms) = match creds {
        Credentials::Password(pw) => (pw.clone(), vec![Mechanism::Plain, Mechanism::Login]),
        Credentials::OAuth2 { access_token } => (access_token.clone(), vec![Mechanism::Xoauth2]),
    };
    Ok(builder
        .port(server.port)
        .credentials(SmtpCreds::new(username.to_string(), secret))
        .authentication(mechanisms)
        .build())
}

#[instrument(skip(creds, message), fields(host = %server.host, port = server.port))]
pub async fn send(
    server: &ServerConfig,
    username: &str,
    creds: &Credentials,
    message: Message,
) -> Result<(), ProtocolError> {
    let t = transport(server, username, creds)?;
    let resp = t.send(message).await.map_err(|e| {
        if e.is_permanent() && e.to_string().contains("535") {
            ProtocolError::Auth(e.to_string())
        } else {
            ProtocolError::Smtp(e.to_string())
        }
    })?;
    info!(code = %resp.code(), "message sent");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_plain_text_message() {
        let m = build(&Draft {
            from: "Me <me@example.com>",
            to: &["a@example.com", "b@example.com"],
            subject: "Hi",
            body: "Hello",
        })
        .unwrap();
        let raw = String::from_utf8(m.formatted()).unwrap();
        assert!(raw.contains("Subject: Hi"));
        assert!(raw.contains("To: a@example.com, b@example.com"));
        assert!(raw.contains("Hello"));
    }

    #[test]
    fn rejects_bad_address() {
        assert!(build(&Draft { from: "not an address", to: &[], subject: "", body: "" }).is_err());
    }
}
