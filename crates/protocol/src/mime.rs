//! Turning a raw message into something readable: text, and a list of attachments.

use mail_parser::{MessageParser, PartKind};
use rustle_domain::{AttachmentInfo, MessageBody};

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
