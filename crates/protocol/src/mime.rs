//! Turning a raw message into something readable: text, and a list of attachments.

use mail_parser::{MessageParser, PartKind};
use rustle_domain::{AttachmentInfo, MessageBody, OutgoingAttachment};

const WRAP_WIDTH: usize = 100;

/// Parse a full message. Never fails: unreadable input gives an empty body.
pub fn parse_body(raw: &[u8]) -> MessageBody {
    let Some(msg) = MessageParser::default().parse(raw) else {
        return MessageBody { text: String::from_utf8_lossy(raw).into_owned(), ..Default::default() };
    };

    // The first part of the text body is either real text, or HTML when the message has no text version.
    let (text, from_html) = match msg.text_body().next() {
        Some(part) => match part.kind() {
            PartKind::Text => (part.text().map(|t| t.into_owned()).unwrap_or_default(), false),
            PartKind::Html => (part.text().map(|h| html_to_text(&h)).unwrap_or_default(), true),
            _ => (String::new(), false),
        },
        None => (String::new(), false),
    };

    let attachments = msg
        .attachments()
        .enumerate()
        .map(|(index, part)| {
            let mime = part
                .content_type()
                .map(|ct| match ct.subtype() {
                    Some(sub) => format!("{}/{}", ct.ctype(), sub),
                    None => ct.ctype().to_string(),
                })
                .unwrap_or_else(|| "application/octet-stream".into());
            AttachmentInfo {
                index,
                filename: part
                    .attachment_name()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("attachment-{}", index + 1)),
                mime,
                size: part.decoded_len(),
            }
        })
        .collect();

    MessageBody { text: tidy(&text), from_html, attachments }
}

/// The decoded bytes of attachment number `index`.
pub fn attachment_bytes(raw: &[u8], index: usize) -> Option<Vec<u8>> {
    let msg = MessageParser::default().parse(raw)?;
    msg.attachments().nth(index).map(|p| p.decoded().into_owned())
}

/// All attachments with their bytes, for forwarding.
pub fn all_attachments(raw: &[u8]) -> Vec<OutgoingAttachment> {
    let Some(msg) = MessageParser::default().parse(raw) else { return Vec::new() };
    let infos = parse_body(raw).attachments;
    msg.attachments()
        .zip(infos)
        .map(|(part, info)| OutgoingAttachment {
            filename: info.filename,
            mime: info.mime,
            data: part.decoded().into_owned(),
        })
        .collect()
}

/// Threading headers of a message: its Message-ID and its References chain.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThreadInfo {
    pub message_id: Option<String>,
    pub references: Vec<String>,
    /// Where replies should go, if the sender asked for somewhere other than From.
    pub reply_to: Vec<String>,
    pub cc: Vec<String>,
}

pub fn thread_info(raw: &[u8]) -> ThreadInfo {
    let Some(msg) = MessageParser::default().parse(raw) else { return ThreadInfo::default() };
    let wrap = |id: &str| format!("<{}>", id.trim_matches(|c| c == '<' || c == '>'));
    let list = |a: Option<mail_parser::AddressList<'_>>| -> Vec<String> {
        a.map(|a| {
            a.mailboxes()
                .filter_map(|m| {
                    let email = m.address()?;
                    Some(match m.name().map(str::trim) {
                        Some(n) if !n.is_empty() && !n.eq_ignore_ascii_case(email) => {
                            if n.chars()
                                .any(|c| matches!(c, ',' | ';' | '@' | '<' | '>' | '"' | ':' | '(' | ')' | '[' | ']'))
                            {
                                format!("\"{}\" <{email}>", n.replace('"', "'"))
                            } else {
                                format!("{n} <{email}>")
                            }
                        }
                        _ => email.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
    };
    ThreadInfo {
        message_id: msg.message_id().map(wrap),
        references: msg.references().map(|l| l.iter().map(wrap).collect()).unwrap_or_default(),
        reply_to: list(msg.reply_to()),
        cc: list(msg.cc()),
    }
}

pub fn html_to_text(html: &str) -> String {
    html2text::from_read(html.as_bytes(), WRAP_WIDTH).unwrap_or_else(|_| html.to_string())
}

/// Normalise line endings and squeeze runs of blank lines.
fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank_run = 0;
    for line in text.replace("\r\n", "\n").lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
        } else {
            blank_run = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: &[u8] = b"From: a@b.c\r\nSubject: hi\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHallo,\r\n\r\n\r\n\r\nTot zaterdag!\r\n";

    const MULTI: &[u8] = b"From: a@b.c\r\nSubject: pics\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"XX\"\r\n\r\n\
--XX\r\nContent-Type: multipart/alternative; boundary=\"YY\"\r\n\r\n\
--YY\r\nContent-Type: text/plain\r\n\r\nPlain version\r\n\
--YY\r\nContent-Type: text/html\r\n\r\n<p>HTML <b>version</b></p>\r\n\
--YY--\r\n\
--XX\r\nContent-Type: image/jpeg\r\nContent-Disposition: attachment; filename=\"dragon.jpg\"\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8gZHJhZ29u\r\n\
--XX--\r\n";

    const HTML_ONLY: &[u8] = b"From: a@b.c\r\nContent-Type: text/html\r\n\r\n<html><body><h1>Factuur</h1><p>Bedrag: <b>64,50</b></p><a href=\"https://telenet.be\">Bekijk</a></body></html>\r\n";

    #[test]
    fn plain_text_is_tidied() {
        let b = parse_body(PLAIN);
        assert_eq!(b.text, "Hallo,\n\nTot zaterdag!");
        assert!(!b.from_html);
        assert!(b.attachments.is_empty());
    }

    #[test]
    fn prefers_plain_over_html_and_lists_attachments() {
        let b = parse_body(MULTI);
        assert_eq!(b.text, "Plain version");
        assert_eq!(b.attachments.len(), 1);
        let a = &b.attachments[0];
        assert_eq!((a.filename.as_str(), a.mime.as_str(), a.size), ("dragon.jpg", "image/jpeg", 12));
        assert_eq!(attachment_bytes(MULTI, 0).unwrap(), b"hello dragon");
        assert!(attachment_bytes(MULTI, 1).is_none());
    }

    #[test]
    fn html_only_becomes_readable_text() {
        let b = parse_body(HTML_ONLY);
        assert!(b.from_html);
        assert!(b.text.contains("Factuur"), "{}", b.text);
        assert!(b.text.contains("64,50"), "{}", b.text);
        assert!(b.text.contains("telenet.be"), "{}", b.text);
        assert!(!b.text.contains("<p>"));
    }

    #[test]
    fn junk_does_not_panic() {
        let _ = parse_body(b"");
        let _ = parse_body(&[0xff, 0x00, 0x13]);
    }
}

#[cfg(test)]
mod thread_tests {
    use super::*;

    #[test]
    fn thread_headers_are_read() {
        let raw = b"Message-ID: <abc@x.be>\r\nReferences: <one@x.be> <two@x.be>\r\nSubject: s\r\n\r\nbody\r\n";
        let t = thread_info(raw);
        assert_eq!(t.message_id.as_deref(), Some("<abc@x.be>"));
        assert_eq!(t.references, vec!["<one@x.be>", "<two@x.be>"]);
        assert_eq!(thread_info(b"Subject: none\r\n\r\n").message_id, None);
        let t = thread_info(b"Reply-To: List <list@x.be>\r\nCc: a@x.be, \"Bart V\" <b@x.be>\r\n\r\n");
        assert_eq!(t.reply_to, vec!["List <list@x.be>"]);
        assert_eq!(t.cc, vec!["a@x.be", "Bart V <b@x.be>"]);
        let t = thread_info(b"Cc: \"Stripe, Inc\" <s@x.be>, \"me@x.be\" <me@x.be>\r\n\r\n");
        assert_eq!(t.cc, vec!["\"Stripe, Inc\" <s@x.be>", "me@x.be"], "names stay one recipient");
    }

    #[test]
    fn forwarded_attachments_keep_bytes() {
        let raw = b"Subject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n--b\r\nContent-Type: application/pdf; name=\"a.pdf\"\r\nContent-Disposition: attachment; filename=\"a.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--\r\n";
        let all = all_attachments(raw);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].filename, "a.pdf");
        assert_eq!(all[0].mime, "application/pdf");
        assert_eq!(all[0].data, b"%PDF-1.4\n");
    }
}
