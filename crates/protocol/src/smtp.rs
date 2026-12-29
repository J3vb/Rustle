//! Sending mail over SMTP.

use lettre::Message;
use lettre::message::{
    Attachment, Body, Mailbox, Mailboxes, MultiPart, SinglePart,
    header::{Bcc, Cc, ContentTransferEncoding, ContentType, To},
};
use lettre::transport::smtp::authentication::{Credentials as SmtpCreds, Mechanism};
use lettre::transport::smtp::client::{AsyncSmtpConnection, TlsParameters};
use lettre::transport::smtp::extension::{ClientId, Extension};
use lettre::transport::smtp::response::{Category, Detail, Severity};
use rustle_accounts::Credentials;
use rustle_domain::{OutgoingAttachment, OutgoingDraft, Security, ServerConfig};
use tracing::{info, instrument};

use crate::{ProtocolError, headers, server_words};

pub use lettre::Message as OutgoingMessage;

pub struct Draft<'a> {
    pub from: &'a str,
    pub to: &'a [&'a str],
    pub subject: &'a str,
    pub body: &'a str,
}

/// Build a plain-text message.
pub fn build(d: &Draft<'_>) -> Result<Message, ProtocolError> {
    let from = parse_recipient(d.from)?;
    let to: Vec<Mailbox> = d.to.iter().map(|s| parse_recipient(s)).collect::<Result<_, _>>()?;
    let mut b = Message::builder().from(from).subject(headers::one_line(d.subject));
    if !to.is_empty() {
        b = b.header(To::from(Mailboxes::from_iter(to)));
    }
    b.header(ContentType::TEXT_PLAIN).body(d.body.to_string()).map_err(|e| ProtocolError::Smtp(e.to_string()))
}

/// Read one recipient as the user (or a reply) wrote it: `addr`, `Name <addr>` or
/// `"Name, with comma" <addr>`. Names with `@`, commas or quotes are fine; a name
/// that is just the address again is dropped. Control characters / line breaks in
/// display names are stripped so headers cannot be corrupted or split.
pub fn parse_recipient(entry: &str) -> Result<Mailbox, ProtocolError> {
    let bad = |e: &dyn std::fmt::Display| ProtocolError::Smtp(format!("bad address {entry}: {e}"));
    let e = mailbox_without_trailing_comments(entry);
    let (name, addr) = match split_angle_recipient(e) {
        Some((n, a)) => (n, a),
        None => ("", e),
    };
    // A phrase can contain both atoms and quoted words. Strip paired
    // delimiters while keeping escaped punctuation in the displayed name.
    let mut display = String::with_capacity(name.len());
    let mut quoted = false;
    let mut depth = 0usize;
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' if depth == 0 => quoted = !quoted,
            '\\' if quoted || depth > 0 => display.push(chars.next().unwrap_or(c)),
            '(' if !quoted => {
                depth += 1;
                display.push(c);
            }
            ')' if depth > 0 => {
                depth -= 1;
                display.push(c);
            }
            _ => display.push(c),
        }
    }
    let name = headers::one_line(display.trim());
    let address = addr.parse().map_err(|err| bad(&err))?;
    let name = (!name.is_empty() && !name.eq_ignore_ascii_case(addr)).then_some(name);
    Ok(Mailbox::new(name, address))
}

/// Remove complete comments after an angle address, never part of a name or
/// a second address. Sharing this boundary keeps aliases and delivery in sync.
pub fn mailbox_without_trailing_comments(entry: &str) -> &str {
    let entry = entry.trim();
    if !entry.ends_with(')') {
        return entry;
    }
    let (mut depth, mut quoted, mut escaped) = (0usize, false, false);
    let mut end = None;
    for (i, ch) in entry.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if quoted || depth > 0 => escaped = true,
            '(' if !quoted => depth += 1,
            ')' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            _ if end.is_some() && !ch.is_whitespace() => return entry,
            '"' => quoted = !quoted,
            '>' if !quoted => end = Some(i + 1),
            _ => {}
        }
    }
    match end {
        Some(i) if depth == 0 && entry[..i].contains('<') => &entry[..i],
        _ => entry,
    }
}

fn split_angle_recipient(entry: &str) -> Option<(&str, &str)> {
    let b = entry.len().checked_sub(1)?;
    if entry.as_bytes()[b] != b'>' {
        return None;
    }
    let (mut in_quotes, mut escaped, mut last_lt) = (false, false, None);
    let mut depth = 0usize;
    for (i, byte) in entry[..b].bytes().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match byte {
            b'\\' if in_quotes || depth > 0 => escaped = true,
            b'(' if !in_quotes => depth += 1,
            b')' if depth > 0 => depth -= 1,
            b'"' if depth == 0 => in_quotes = !in_quotes,
            b'<' if !in_quotes && depth == 0 => last_lt = Some(i),
            _ => {}
        }
    }
    let a = last_lt?;
    Some((entry[..a].trim(), entry[a + 1..b].trim()))
}

/// Normalize a domain for an RFC 5322 `Message-ID`: convert internationalized domains to
/// ASCII punycode and fall back to `rustle.invalid` if invalid or containing control chars.
fn message_id_domain(from_email: &str) -> String {
    let Some((_, raw)) = from_email.rsplit_once('@') else { return "rustle.invalid".into() };
    let raw = raw.trim();
    if raw.is_empty() || raw.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return "rustle.invalid".into();
    }
    match url::Host::parse(raw) {
        Ok(url::Host::Domain(d)) if !d.is_empty() && d.is_ascii() => d,
        _ => "rustle.invalid".into(),
    }
}

/// A Message-ID on the sender's own domain; spam filters distrust `@localhost`.
pub fn message_id_for(from_email: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let domain = message_id_domain(from_email);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&(nanos, n, std::process::id()), &mut h);
    format!("<{:x}.{:016x}@{domain}>", nanos, std::hash::Hasher::finish(&h))
}

/// A mark for one draft's copies on the server: letters and digits only, unique enough.
pub fn draft_token() -> String {
    let id = message_id_for("x@rustle.invalid");
    id.trim_start_matches('<').split('@').next().unwrap_or_default().replace('.', "")
}

/// A message ready to go out.
pub struct Composed {
    /// What the server gets. It has no Bcc line, so nobody can see who was in Bcc.
    pub message: Message,
    /// The same message with the Bcc line, for the sender's own Sent folder.
    pub sent_copy: Vec<u8>,
}

/// Build a full message from what the user wrote: recipients, threading headers, attachments.
pub fn compose(
    from_name: &str,
    from_email: &str,
    d: &OutgoingDraft,
    attachments: &[OutgoingAttachment],
) -> Result<Composed, ProtocolError> {
    compose_inner(from_name, from_email, d, attachments, None)
}

/// The header that marks a copy kept in the server's Drafts folder.
pub const DRAFT_HEADER: &str = "X-Rustle-Draft";

/// The Message-ID every copy of one draft gets. Servers search Message-ID even when
/// they ignore other headers (Gmail does), so this is what finds the old copy.
pub fn draft_message_id(token: &str) -> String {
    format!("<{token}@rustle.invalid>")
}

/// A message still being written, for the server's Drafts folder: it may have no
/// recipients yet, and carries `X-Rustle-Draft: token` so a newer copy can replace it.
pub fn compose_draft(
    from_name: &str,
    from_email: &str,
    d: &OutgoingDraft,
    attachments: &[OutgoingAttachment],
    token: &str,
) -> Result<Vec<u8>, ProtocolError> {
    Ok(compose_inner(from_name, from_email, d, attachments, Some(token))?.sent_copy)
}

fn compose_inner(
    from_name: &str,
    from_email: &str,
    d: &OutgoingDraft,
    attachments: &[OutgoingAttachment],
    draft_token: Option<&str>,
) -> Result<Composed, ProtocolError> {
    let bad = |s: &str, e: &dyn std::fmt::Display| ProtocolError::Smtp(format!("bad address {s}: {e}"));
    // Sent as one of the account's other addresses: that address and its name.
    let (from_name, from_email) = match &d.from {
        Some(a) => (a.name.as_deref().unwrap_or(""), a.email.as_str()),
        None => (from_name, from_email),
    };
    let name = headers::one_line(from_name);
    let from = from_email
        .trim()
        .parse()
        .map(|addr| {
            Mailbox::new((!name.is_empty() && !name.eq_ignore_ascii_case(from_email.trim())).then_some(name), addr)
        })
        .map_err(|e| bad(from_email, &e))?;
    let own = from.email.clone();
    let msg_id = match draft_token {
        Some(t) => draft_message_id(t),
        None => d
            .message_id
            .as_deref()
            .filter(|id| id.starts_with('<') && id.ends_with('>') && id.bytes().all(|b| b > 0x20 && b < 0x7f))
            .map(str::to_string)
            .unwrap_or_else(|| message_id_for(from_email)),
    };
    let mut b =
        Message::builder().from(from).subject(headers::one_line(d.subject.trim())).message_id(Some(msg_id)).date_now();
    if d.to.is_empty() && d.cc.is_empty() && d.bcc.is_empty() {
        if draft_token.is_none() {
            return Err(ProtocolError::Smtp("no recipients".into()));
        }
        // A draft is never sent from here; the builder only wants someone to address.
        let envelope = lettre::address::Envelope::new(Some(own.clone()), vec![own])
            .map_err(|e| ProtocolError::Smtp(e.to_string()))?;
        b = b.envelope(envelope);
    }
    // Build To / Cc / Bcc as single Mailboxes collections so lettre never re-parses
    // earlier recipients in a loop (which could silently drop recipients on edge-case names).
    let to_list: Vec<Mailbox> = d.to.iter().map(|s| parse_recipient(s)).collect::<Result<_, _>>()?;
    let cc_list: Vec<Mailbox> = d.cc.iter().map(|s| parse_recipient(s)).collect::<Result<_, _>>()?;
    let bcc_list: Vec<Mailbox> = d.bcc.iter().map(|s| parse_recipient(s)).collect::<Result<_, _>>()?;
    if !to_list.is_empty() {
        b = b.header(To::from(Mailboxes::from_iter(to_list)));
    }
    if !cc_list.is_empty() {
        b = b.header(Cc::from(Mailboxes::from_iter(cc_list)));
    }
    if !bcc_list.is_empty() {
        b = b.header(Bcc::from(Mailboxes::from_iter(bcc_list)));
    }
    // Keep the Bcc line for our own copy; it is taken out again before sending.
    b = b.keep_bcc();
    if let Some(id) = &d.in_reply_to {
        b = b.in_reply_to(id.clone());
        let mut refs = d.references.clone();
        if !refs.contains(id) {
            refs.push(id.clone());
        }
        b = b.references(refs.join(" "));
    }
    let text = SinglePart::plain(d.body.replace("\r\n", "\n"));
    // With formatting the mail holds the text twice: plain, and as HTML. The
    // reader's mail program picks the one it can show.
    let html = d.html.as_ref().map(|html| SinglePart::html(html.clone()));
    // Pictures inside the HTML travel next to it, in one "related" part.
    let mut related = None;
    if let Some(page) = &html
        && !d.pictures.is_empty()
    {
        let mut parts = MultiPart::related().singlepart(page.clone());
        for p in &d.pictures {
            let ct = ContentType::parse(&p.mime).map_err(|e| ProtocolError::Smtp(format!("bad picture: {e}")))?;
            parts = parts.singlepart(Attachment::new_inline(p.cid.clone()).body(p.data.clone(), ct));
        }
        related = Some(parts);
    }
    // An answer to an invitation: the organizer's calendar program reads this part.
    let calendar = match &d.calendar {
        Some(c) => {
            let method: String = c.method.chars().filter(char::is_ascii_alphabetic).collect();
            let ct = ContentType::parse(&format!("text/calendar; method={method}; charset=UTF-8"))
                .map_err(|e| ProtocolError::Smtp(format!("bad calendar part: {e}")))?;
            Some(SinglePart::builder().header(ct).body(c.ics.clone()))
        }
        None => None,
    };
    let both = (html.is_some() || calendar.is_some()).then(|| {
        let mut parts = MultiPart::alternative().singlepart(text.clone());
        match related {
            Some(related) => parts = parts.multipart(related),
            None => {
                if let Some(html) = html {
                    parts = parts.singlepart(html);
                }
            }
        }
        if let Some(calendar) = calendar {
            parts = parts.singlepart(calendar);
        }
        parts
    });
    let result = if attachments.is_empty() {
        match both {
            Some(both) => b.multipart(both),
            None => b.singlepart(text),
        }
    } else {
        let mut mixed = match both {
            Some(both) => MultiPart::mixed().multipart(both),
            None => MultiPart::mixed().singlepart(text),
        };
        for a in attachments {
            let body = Body::new(a.data.clone());
            // A mail inside a mail may not be encoded (RFC 2046). One that lettre has to
            // encode (accents, very long lines) goes as a plain file, with the same name.
            let encoded = body.encoding() != ContentTransferEncoding::SevenBit;
            let mime = if encoded && a.mime.to_ascii_lowercase().starts_with("message/") {
                "application/octet-stream"
            } else {
                &a.mime
            };
            let ct = ContentType::parse(mime).unwrap_or(ContentType::parse("application/octet-stream").expect("valid"));
            mixed = mixed.singlepart(Attachment::new(a.filename.clone()).body(body, ct));
        }
        b.multipart(mixed)
    };
    let mut message = result.map_err(|e| ProtocolError::Smtp(e.to_string()))?;
    if let Some(token) = draft_token {
        use lettre::message::header::{HeaderName, HeaderValue};
        message.headers_mut().insert_raw(HeaderValue::new(HeaderName::new_from_ascii_str(DRAFT_HEADER), token.into()));
    }
    let sent_copy = message.formatted();
    message.headers_mut().remove::<lettre::message::header::Bcc>();
    Ok(Composed { message, sent_copy })
}

/// Keep setup separate from delivery. Any number of DNS results, a stalled
/// TLS handshake or a slow login can exhaust the deadline before MAIL FROM.
async fn login(
    server: &ServerConfig,
    username: &str,
    creds: &Credentials,
) -> Result<AsyncSmtpConnection, lettre::transport::smtp::Error> {
    let hello = ClientId::default();
    let tls = match server.security {
        Security::Tls => Some(TlsParameters::new(server.host.clone())?),
        Security::StartTls | Security::Plain => None,
    };
    let address = (server.host.as_str(), server.port);
    let per_address = Some(std::time::Duration::from_secs(60));
    let mut conn = AsyncSmtpConnection::connect_tokio1(address, per_address, &hello, tls, None).await?;
    if server.security == Security::StartTls {
        conn.starttls(TlsParameters::new(server.host.clone())?, &hello).await?;
    }
    let (secret, mechanisms) = match creds {
        Credentials::Password(pw) => (pw.clone(), vec![Mechanism::Plain, Mechanism::Login]),
        Credentials::OAuth2 { access_token } => (access_token.clone(), vec![Mechanism::Xoauth2]),
    };
    conn.auth(&mechanisms, &SmtpCreds::new(username.to_string(), secret)).await?;
    Ok(conn)
}

/// True when the SMTP server returned a structured RFC 4954 permanent authentication failure
/// (530 Authentication required, 534 mechanism too weak, or 535 credentials invalid).
fn is_smtp_auth_error(e: &lettre::transport::smtp::Error) -> bool {
    e.status().is_some_and(|c| {
        c.severity == Severity::PermanentNegativeCompletion
            && c.category == Category::Unspecified3
            && matches!(c.detail, Detail::Zero | Detail::Four | Detail::Five)
    })
}

const SMTP_CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const SMTP_SEND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);
/// The slowest upload that is still given the time to finish (128 kbit/s).
const SMTP_SLOWEST_BYTES_PER_SECOND: u64 = 16 * 1024;

/// How long handing over a message of this size may take: a big one on a slow line gets more.
fn delivery_limit(bytes: usize) -> std::time::Duration {
    SMTP_SEND_TIMEOUT + std::time::Duration::from_secs(bytes as u64 / SMTP_SLOWEST_BYTES_PER_SECOND)
}

fn send_error(e: lettre::transport::smtp::Error, delivery_started: bool) -> ProtocolError {
    let said = server_words::smtp(&e);
    if is_smtp_auth_error(&e) {
        ProtocolError::Auth(said)
    } else if e.is_permanent() {
        ProtocolError::Rejected(said)
    } else if !delivery_started || e.is_transient() || e.is_client() {
        ProtocolError::Smtp(said)
    } else {
        ProtocolError::SendUncertain(said)
    }
}

/// A missing reply to QUIT cannot undo a confirmed delivery.
fn finish(mut conn: AsyncSmtpConnection) {
    tokio::spawn(async move {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), conn.quit()).await;
    });
}

/// Sign in to the outgoing server without sending anything, to check the server and the login.
#[instrument(skip(server, username, creds), fields(host = %server.host, port = server.port))]
pub async fn check(server: &ServerConfig, username: &str, creds: &Credentials) -> Result<(), ProtocolError> {
    let res = tokio::time::timeout(SMTP_CHECK_TIMEOUT, async {
        let mut conn = login(server, username, creds).await?;
        let connected = conn.test_connected().await;
        if connected {
            finish(conn);
        }
        Ok::<_, lettre::transport::smtp::Error>(connected)
    })
    .await
    .map_err(|_| ProtocolError::Timeout(SMTP_CHECK_TIMEOUT.as_secs()))?;
    match res {
        Ok(true) => {
            info!("outgoing server accepted the login");
            Ok(())
        }
        Ok(false) => Err(ProtocolError::Smtp("the outgoing server did not answer".into())),
        Err(e) if is_smtp_auth_error(&e) => Err(ProtocolError::Auth(server_words::smtp(&e))),
        Err(e) => Err(ProtocolError::Smtp(server_words::smtp(&e))),
    }
}

#[instrument(skip(server, username, creds, message), fields(host = %server.host, port = server.port))]
pub async fn send(
    server: &ServerConfig,
    username: &str,
    creds: &Credentials,
    message: Message,
) -> Result<(), ProtocolError> {
    let deadline = tokio::time::Instant::now() + SMTP_SEND_TIMEOUT;
    let mut conn = tokio::time::timeout_at(deadline, login(server, username, creds))
        .await
        .map_err(|_| ProtocolError::Timeout(SMTP_SEND_TIMEOUT.as_secs()))?
        .map_err(|e| send_error(e, false))?;
    // Once delivery starts, silence is ambiguous. Only an explicit refusal
    // or a local validation error gives us permission to try again.
    // A server without SMTPUTF8 can never take such an address: trying again will not help.
    let envelope = message.envelope();
    let plain = envelope.from().into_iter().chain(envelope.to()).all(|a| AsRef::<str>::as_ref(a).is_ascii());
    if !plain && !conn.server_info().supports_feature(Extension::SmtpUtfEight) {
        finish(conn);
        return Err(ProtocolError::Rejected(
            "it cannot send to or from an address with accents or other special letters".into(),
        ));
    }
    let bytes = message.formatted();
    let limit = delivery_limit(bytes.len());
    let resp = tokio::time::timeout(limit, conn.send(envelope, &bytes))
        .await
        .map_err(|_| ProtocolError::SendUncertain(format!("timed out after {}s", limit.as_secs())))?
        .map_err(|e| send_error(e, true))?;
    finish(conn);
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

    #[tokio::test]
    async fn check_fails_when_no_outgoing_server_answers() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
        let creds = Credentials::Password("pw".into());
        assert!(check(&server, "me", &creds).await.is_err());
    }

    /// A tiny SMTP server that accepts the whole message but never confirms delivery.
    async fn unconfirmed_server(stall: bool) -> u16 {
        fake_server(stall.then_some(SMTP_SEND_TIMEOUT + std::time::Duration::from_secs(1)), false).await
    }

    /// One that takes `wait` after the mail and then says it has it.
    async fn slow_to_confirm(wait: std::time::Duration) -> u16 {
        fake_server(Some(wait), true).await
    }

    async fn fake_server(wait: Option<std::time::Duration>, confirm: bool) -> u16 {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            write.write_all(b"220 hi\r\n").await.unwrap();
            let mut lines = BufReader::new(read).lines();
            let mut in_data = false;
            while let Ok(Some(line)) = lines.next_line().await {
                let reply: &[u8] = if in_data {
                    if line == "." {
                        if let Some(wait) = wait {
                            tokio::time::pause();
                            tokio::time::sleep(wait).await;
                        }
                        if confirm {
                            let _ = write.write_all(b"250 queued\r\n").await;
                        }
                        return;
                    }
                    continue;
                } else if line.starts_with("EHLO") {
                    b"250-hi\r\n250 AUTH PLAIN LOGIN\r\n"
                } else if line.starts_with("AUTH") {
                    b"235 ok\r\n"
                } else if line.starts_with("DATA") {
                    in_data = true;
                    b"354 go\r\n"
                } else {
                    b"250 ok\r\n"
                };
                write.write_all(reply).await.unwrap();
            }
        });
        port
    }

    fn test_mail() -> Message {
        build(&Draft { from: "me@example.com", to: &["a@example.com"], subject: "Hi", body: "Hello" }).unwrap()
    }

    /// Audit M8: the server took the mail and the line broke before its answer. Sending it
    /// again by itself sent it twice.
    #[tokio::test]
    async fn a_line_that_breaks_after_the_mail_is_uncertain() {
        let port = unconfirmed_server(false).await;
        let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
        let err = send(&server, "me", &Credentials::Password("pw".into()), test_mail()).await.unwrap_err();
        assert!(matches!(err, ProtocolError::SendUncertain(_)), "{err:?}");
    }

    #[tokio::test]
    async fn a_deadline_while_waiting_for_delivery_confirmation_still_stops_retries() {
        let port = unconfirmed_server(true).await;
        let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
        let err = send(&server, "me", &Credentials::Password("pw".into()), test_mail()).await.unwrap_err();
        assert!(matches!(err, ProtocolError::SendUncertain(ref msg) if msg.contains("timed out")), "{err:?}");
    }

    #[tokio::test]
    async fn requiring_starttls_never_falls_back_to_an_unencrypted_login() {
        let port = unconfirmed_server(false).await;
        let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::StartTls };
        let err = send(&server, "me", &Credentials::Password("pw".into()), test_mail()).await.unwrap_err();
        assert!(matches!(err, ProtocolError::Smtp(ref msg) if msg.contains("STARTTLS")), "{err:?}");
    }

    #[tokio::test]
    async fn no_server_at_all_is_a_plain_failure_that_is_retried() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
        let err = send(&server, "me", &Credentials::Password("pw".into()), test_mail()).await.unwrap_err();
        assert!(matches!(err, ProtocolError::Smtp(_)), "{err:?}");
    }

    #[tokio::test]
    async fn a_login_that_uses_the_whole_send_deadline_is_retried() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        // Freeze time only once the TCP connection is up, then stall before authentication.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
        let creds = Credentials::Password("pw".into());
        let task = tokio::spawn(async move { send(&server, "me", &creds, test_mail()).await });
        let (mut socket, _) = listener.accept().await.unwrap();
        socket.write_all(b"220 hi\r\n").await.unwrap();
        let mut lines = BufReader::new(socket).lines();
        assert!(lines.next_line().await.unwrap().unwrap().starts_with("EHLO"));
        tokio::time::pause();
        tokio::time::advance(SMTP_SEND_TIMEOUT).await;
        let err = task.await.unwrap().unwrap_err();
        assert!(matches!(err, ProtocolError::Timeout(180)), "{err:?}");
    }

    /// Review D6: a mail with an accent in an address was tried again for ever.
    #[tokio::test]
    async fn an_address_the_server_cannot_take_is_refused_for_good() {
        let port = unconfirmed_server(false).await;
        let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
        let mail =
            build(&Draft { from: "me@example.com", to: &["jos\u{e9}@example.com"], subject: "Hi", body: "Hello" })
                .unwrap();
        let err = send(&server, "me", &Credentials::Password("pw".into()), mail).await.unwrap_err();
        assert!(matches!(err, ProtocolError::Rejected(ref msg) if msg.contains("accents")), "{err:?}");
    }

    /// Review D6: with one fixed limit a big mail on a slow line could never go out.
    #[tokio::test]
    async fn a_big_mail_gets_longer_to_go_out() {
        assert_eq!(delivery_limit(2_000), SMTP_SEND_TIMEOUT);
        // 25 MB at 1 Mbit/s takes about 200 seconds.
        assert!(delivery_limit(25 * 1024 * 1024).as_secs() > 1_000);

        // The server answers five minutes after it has the whole mail.
        let port = slow_to_confirm(std::time::Duration::from_secs(300)).await;
        let server = ServerConfig { host: "127.0.0.1".into(), port, security: Security::Plain };
        let body = "A line of a long mail.\n".repeat(150_000);
        let mail =
            build(&Draft { from: "me@example.com", to: &["a@example.com"], subject: "Hi", body: &body }).unwrap();
        send(&server, "me", &Credentials::Password("pw".into()), mail).await.unwrap();
    }

    #[test]
    fn rejects_bad_address() {
        assert!(build(&Draft { from: "not an address", to: &[], subject: "", body: "" }).is_err());
    }

    fn draft() -> OutgoingDraft {
        OutgoingDraft {
            to: vec!["Anna <anna@example.be>".into()],
            cc: vec!["bart@example.com".into()],
            subject: "Re: Plans".into(),
            body: "Sounds good.\n\n> old text".into(),
            in_reply_to: Some("<orig@example.be>".into()),
            references: vec!["<first@example.be>".into()],
            ..Default::default()
        }
    }

    /// Feature list: "Aliases (send-as addresses)".
    #[test]
    fn an_alias_is_the_sender_and_the_envelope() {
        let d = OutgoingDraft {
            from: Some(rustle_domain::Address { name: Some("Shop".into()), email: "info@example.be".into() }),
            ..draft()
        };
        let c = compose("Jeroen", "me@telenet.be", &d, &[]).unwrap();
        let raw = String::from_utf8(c.message.formatted()).unwrap();
        assert!(raw.contains("From: Shop <info@example.be>"), "{raw}");
        assert!(!raw.contains("me@telenet.be"), "{raw}");
        assert_eq!(c.message.envelope().from().map(|a| a.to_string()).as_deref(), Some("info@example.be"));
    }

    #[test]
    fn compose_sets_threading_and_recipients() {
        let m = compose("Jeroen", "me@telenet.be", &draft(), &[]).unwrap().message;
        let raw = String::from_utf8(m.formatted()).unwrap();
        assert!(raw.contains("From: Jeroen <me@telenet.be>"), "{raw}");
        assert!(raw.contains("Cc: bart@example.com"));
        assert!(raw.contains("In-Reply-To: <orig@example.be>"));
        assert!(raw.contains("References: <first@example.be> <orig@example.be>"));
        assert!(raw.contains("Message-ID: <"));
        assert!(raw.contains("Date: "));
        let body = crate::mime::parse_body(raw.as_bytes());
        assert!(body.text.contains("Sounds good."));
    }

    /// Review finding: there was no Bcc at all.
    #[test]
    fn bcc_people_get_the_mail_but_are_not_named_in_it() {
        let mut d = draft();
        d.bcc = vec!["Boss <boss@example.com>".into()];
        let c = compose("Jeroen", "me@example.com", &d, &[]).unwrap();
        let to: Vec<String> = c.message.envelope().to().iter().map(|a| a.to_string()).collect();
        assert_eq!(to, ["anna@example.be", "bart@example.com", "boss@example.com"]);
        let wire = String::from_utf8(c.message.formatted()).unwrap();
        assert!(!wire.to_lowercase().contains("boss"), "{wire}");
        let own = String::from_utf8(c.sent_copy).unwrap();
        assert!(own.contains("Bcc: Boss <boss@example.com>"), "our own copy keeps the list: {own}");
        assert_eq!(
            wire.replace("Bcc: Boss <boss@example.com>\r\n", ""),
            own.replace("Bcc: Boss <boss@example.com>\r\n", "")
        );

        // Only Bcc is enough to send.
        let only = OutgoingDraft { bcc: vec!["boss@example.com".into()], ..Default::default() };
        assert!(compose("", "me@example.com", &only, &[]).is_ok());
    }

    /// Feature list: "Drafts saved to the server Drafts folder".
    #[test]
    fn a_draft_for_the_server_may_have_no_recipients_and_carries_its_mark() {
        let empty = OutgoingDraft { subject: "Half done".into(), body: "Dear".into(), ..Default::default() };
        assert!(compose("", "me@example.com", &empty, &[]).is_err(), "never sent like this");
        let raw = String::from_utf8(compose_draft("Me", "me@example.com", &empty, &[], "abc123").unwrap()).unwrap();
        assert!(raw.contains("X-Rustle-Draft: abc123\r\n"), "{raw}");
        assert!(raw.contains("Message-ID: <abc123@rustle.invalid>\r\n"), "{raw}");
        assert!(raw.contains("Subject: Half done"), "{raw}");
        assert!(!raw.contains("To:"), "{raw}");
        let with_bcc = OutgoingDraft { bcc: vec!["boss@example.com".into()], ..draft() };
        let raw = String::from_utf8(compose_draft("", "me@example.com", &with_bcc, &[], "t").unwrap()).unwrap();
        assert!(raw.contains("Bcc: boss@example.com"), "the own copy keeps Bcc: {raw}");
        let (a, b) = (draft_token(), draft_token());
        assert!(a != b && a.len() >= 16 && a.bytes().all(|c| c.is_ascii_alphanumeric()), "{a}");
    }

    #[test]
    fn compose_with_attachment_roundtrips() {
        let att = OutgoingAttachment {
            filename: "factuur.pdf".into(),
            mime: "application/pdf".into(),
            data: b"%PDF-1.4".to_vec(),
        };
        let m = compose("", "me@telenet.be", &draft(), &[att]).unwrap().message;
        let raw = m.formatted();
        let back = crate::mime::all_attachments(&raw);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].filename, "factuur.pdf");
        assert_eq!(back[0].data, b"%PDF-1.4");
    }

    /// Review 23 Dec 2026: a forwarded mail file with accents or a very long line went out
    /// base64, which the mail standard forbids for `message/rfc822`; some programs cannot read it.
    #[test]
    fn a_mail_inside_a_mail_is_never_encoded() {
        let eml = |name: &str, data: Vec<u8>| OutgoingAttachment {
            filename: name.into(),
            mime: "message/rfc822".into(),
            data,
        };
        let plain = b"Subject: hi\r\n\r\nHello".to_vec();
        let accents = "Subject: hi\r\n\r\nCaf\u{e9}".as_bytes().to_vec();
        let long = format!("Subject: hi\r\n\r\n{}", "a".repeat(2000)).into_bytes();
        let files = [eml("plain.eml", plain), eml("accents.eml", accents), eml("long.eml", long)];
        let raw = compose("", "me@example.com", &draft(), &files).unwrap().message.formatted();
        let back = crate::mime::all_attachments(&raw);
        assert_eq!(
            back.iter().map(|a| (a.filename.as_str(), a.mime.as_str())).collect::<Vec<_>>(),
            [
                ("plain.eml", "message/rfc822"),
                ("accents.eml", "application/octet-stream"),
                ("long.eml", "application/octet-stream"),
            ]
        );
        for (got, sent) in back.iter().zip(&files) {
            assert_eq!(got.data, sent.data, "{}", got.filename);
        }
    }

    /// Review: "Rich text compose". A mail with formatting holds the text twice.
    #[test]
    fn a_mail_with_formatting_goes_out_as_plain_text_and_html() {
        let mut d = draft();
        d.html = Some("<html><body><div>Sounds <b>good</b>.</div></body></html>".into());
        let raw = compose("Jeroen", "me@example.com", &d, &[]).unwrap().message.formatted();
        let text = String::from_utf8_lossy(&raw).to_string();
        assert!(text.contains("multipart/alternative"), "{text}");
        let parsed = mail_parser::MessageParser::default().parse(&raw[..]).unwrap();
        assert_eq!(parsed.body_text(0).unwrap().replace("\r\n", "\n").trim_end(), "Sounds good.\n\n> old text");
        assert!(parsed.body_html(0).unwrap().contains("Sounds <b>good</b>."));
        assert_eq!(parsed.attachments().count(), 0);

        // With a file: the two versions stay together, the file comes after.
        let att = OutgoingAttachment { filename: "a.txt".into(), mime: "text/plain".into(), data: b"file".to_vec() };
        let raw = compose("Jeroen", "me@example.com", &d, &[att]).unwrap().message.formatted();
        let parsed = mail_parser::MessageParser::default().parse(&raw[..]).unwrap();
        assert!(parsed.body_html(0).unwrap().contains("<b>good</b>"));
        assert!(parsed.body_text(0).unwrap().starts_with("Sounds good."));
        let back = crate::mime::all_attachments(&raw);
        assert_eq!(back.iter().map(|a| a.filename.as_str()).collect::<Vec<_>>(), ["a.txt"]);

        // Without formatting nothing changes: one plain text part.
        let raw = compose("Jeroen", "me@example.com", &draft(), &[]).unwrap().message.formatted();
        assert!(!String::from_utf8_lossy(&raw).contains("multipart"), "plain mail stays plain");
    }

    /// Review: "Meeting invites". The answer travels as a calendar part next to the text,
    /// and Rustle reads such a part back as an invitation answer.
    #[test]
    fn an_answer_to_an_invitation_goes_out_as_text_and_calendar() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\nUID:meet-1\r\n\
DTSTART:20261214T090000Z\r\nSUMMARY:Budget café\r\nORGANIZER:mailto:ann@example.org\r\n\
ATTENDEE;PARTSTAT=ACCEPTED:mailto:me@example.com\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let mut d = draft();
        d.body = "Jeroen accepted: Budget café".into();
        d.calendar = Some(rustle_domain::CalendarPart { method: "REPLY".into(), ics: ics.into() });
        let raw = compose("Jeroen", "me@example.com", &d, &[]).unwrap().message.formatted();
        let text = String::from_utf8_lossy(&raw).to_string();
        assert!(text.contains("multipart/alternative"), "{text}");
        assert!(
            text.to_ascii_lowercase().contains("content-type: text/calendar; method=reply; charset=utf-8"),
            "{text}"
        );

        let body = crate::mime::parse_body(&raw);
        assert_eq!(body.text.trim_end(), "Jeroen accepted: Budget café");
        let invite = rustle_calendar::read_invite(body.invite.as_deref().expect("the calendar part is found")).unwrap();
        assert_eq!(invite.method, rustle_calendar::Method::Reply);
        assert_eq!(invite.event.summary, "Budget café");
        assert_eq!(invite.event.attendees[0].status, rustle_calendar::PartStat::Accepted);

        // A mail without one has none, and an attached event file without a METHOD is only a file.
        let plain = compose("Jeroen", "me@example.com", &draft(), &[]).unwrap().message.formatted();
        assert_eq!(crate::mime::parse_body(&plain).invite, None);
        let file = OutgoingAttachment {
            filename: "party.ics".into(),
            mime: "text/calendar".into(),
            data: b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:p\r\nDTSTART:20261231T200000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n".to_vec(),
        };
        let with_file = compose("Jeroen", "me@example.com", &draft(), &[file]).unwrap().message.formatted();
        let body = crate::mime::parse_body(&with_file);
        assert_eq!(body.invite, None);
        assert_eq!(body.attachments.len(), 1, "it is still listed as a file");
    }

    #[test]
    fn compose_refuses_no_recipients_and_bad_addresses() {
        let mut d = draft();
        d.to.clear();
        d.cc.clear();
        assert!(compose("", "me@telenet.be", &d, &[]).is_err());
        d.to = vec!["not an address".into()];
        assert!(compose("", "me@telenet.be", &d, &[]).is_err());
    }

    /// Test report: replying failed with "bad address" when the name held an @ or a comma.
    #[test]
    fn names_with_at_sign_comma_or_quotes_are_sent() {
        let d = OutgoingDraft {
            to: vec![
                "sam@gmail.com <sam@gmail.com>".into(),
                "\"Shop Ireland, Limited\" <invoice+x@shop.example>".into(),
                "Bart (work) <bart@x.be>".into(),
            ],
            subject: "Re: hi".into(),
            body: "ok".into(),
            ..Default::default()
        };
        let m = compose("sam@gmail.com", "sam@gmail.com", &d, &[]).unwrap().message;
        let raw = String::from_utf8(m.formatted()).unwrap();
        assert!(raw.contains("From: sam@gmail.com\r\n"), "a name equal to the address is dropped: {raw}");
        let parsed = mail_parser::MessageParser::default().parse(raw.as_bytes()).unwrap();
        let to: Vec<(Option<String>, String)> = parsed
            .to()
            .unwrap()
            .mailboxes()
            .map(|m| (m.name().map(str::to_string), m.address().unwrap().to_string()))
            .collect();
        assert_eq!(
            to,
            vec![
                (None, "sam@gmail.com".into()),
                (Some("Shop Ireland, Limited".into()), "invoice+x@shop.example".into()),
                (Some("Bart (work)".into()), "bart@x.be".into()),
            ]
        );
        assert!(parse_recipient("not an address").is_err());
        assert!(parse_recipient("Name <>").is_err());
        assert!(parse_recipient("\"Foo <Bar>\"").is_err());
        let quoted = parse_recipient("\"Foo <Bar>\" <foo@example.com>").unwrap();
        assert_eq!(quoted.name.as_deref(), Some("Foo <Bar>"));
        assert_eq!(quoted.email.to_string(), "foo@example.com");
    }

    #[test]
    fn partially_quoted_display_names_survive_smtp_formatting() {
        let entry = r#"Team "Support @ HQ" <help@example.org>"#;
        let recipient = parse_recipient(entry).unwrap();
        assert_eq!(recipient.name.as_deref(), Some("Team Support @ HQ"));
        assert_eq!(recipient.email.to_string(), "help@example.org");
        let escaped = parse_recipient(r#""Shop \"West, HQ\" @ Work" <shop@example.org>"#).unwrap();
        assert_eq!(escaped.name.as_deref(), Some(r#"Shop "West, HQ" @ Work"#));
    }

    /// Test report: Message-IDs ended in @localhost.
    #[test]
    fn message_id_uses_the_sender_domain_and_is_unique() {
        let m = compose("Jeroen", "me@example.be", &draft(), &[]).unwrap().message;
        let raw = String::from_utf8(m.formatted()).unwrap();
        let line = raw.lines().find(|l| l.to_ascii_lowercase().starts_with("message-id:")).unwrap();
        assert!(line.ends_with("@example.be>"), "{line}");
        assert_ne!(message_id_for("a@x.be"), message_id_for("a@x.be"));
        // Internationalized sender domains are converted to ASCII punycode.
        let idn = message_id_for("me@münchen.de");
        assert!(idn.is_ascii() && idn.ends_with("@xn--mnchen-3ya.de>"), "{idn}");
    }

    #[test]
    fn crlf_display_names_do_not_drop_recipients_and_persisted_message_id_is_reused() {
        let mut d = OutgoingDraft {
            to: vec!["First\r\nInjected <first@example.com>".into(), "Second\nPerson <second@example.com>".into()],
            cc: vec!["Third\0Name <third@example.com>".into()],
            bcc: vec!["Hidden\r\nOne <bcc1@example.com>".into(), "Hidden Two <bcc2@example.com>".into()],
            subject: "Hello\r\nBcc: evil@example.com".into(),
            body: "hi".into(),
            message_id: Some("<fixed-id-123@example.be>".into()),
            ..Default::default()
        };
        let composed = compose("Me\r\nBoss", "me@example.be", &d, &[]).unwrap();
        let env = composed.message.envelope();
        let rcpts: Vec<String> = env.to().iter().map(ToString::to_string).collect();
        assert_eq!(
            rcpts,
            vec![
                "first@example.com",
                "second@example.com",
                "third@example.com",
                "bcc1@example.com",
                "bcc2@example.com"
            ]
        );
        let raw = String::from_utf8(composed.message.formatted()).unwrap();
        assert!(raw.contains("Message-ID: <fixed-id-123@example.be>\r\n"), "{raw}");
        // Re-composing the same draft (as on outbox retry) keeps the exact same Message-ID.
        let again = compose("Me", "me@example.be", &d, &[]).unwrap();
        let raw2 = String::from_utf8(again.message.formatted()).unwrap();
        assert!(raw2.contains("Message-ID: <fixed-id-123@example.be>\r\n"), "{raw2}");
        d.message_id = Some("<bad\r\nid@example.be>".into());
        let cleaned = String::from_utf8(compose("Me", "me@example.be", &d, &[]).unwrap().message.formatted()).unwrap();
        assert!(!cleaned.contains("<bad\r\nid@example.be>"));
    }
}
