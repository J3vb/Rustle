//! Mail files (`.eml`) as plain text to read, every file part of a mail for a
//! virus check, and file names made safe to show.

use mail_parser::MessageParser;

use super::{body_of, file_parts};

/// A batch of previews shares a single parsed mail. Each worker decodes only
/// its requested attachment, so the pool still bounds the live decoded bytes.
pub struct AttachmentSource(mail_parser::Message<'static>);

impl AttachmentSource {
    pub fn parse(raw: Vec<u8>) -> Option<Self> {
        MessageParser::default().parse_owned(raw).map(Self)
    }

    pub fn bytes(&self, index: usize) -> Option<Vec<u8>> {
        file_parts(&self.0).nth(index).map(|p| p.decoded().into_owned())
    }
}

/// A file name as it may be shown: no control characters and no marks that turn the
/// writing direction, so `invoice\u{202E}fdp.exe` cannot pass for a PDF.
pub fn shown_name(name: &str) -> String {
    name.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'
                )
        })
        .collect()
}

/// A mail file (`.eml`) as plain text to read: who, when, what, its attachments and its text.
/// Nothing in it is run or loaded: HTML is turned into text.
pub fn eml_as_text(raw: &[u8]) -> String {
    let Some(msg) = MessageParser::default().parse(raw) else {
        return "This file is not a mail Rustle can read.".into();
    };
    let people = |a: Option<mail_parser::AddressList<'_>>| -> String {
        a.map(|a| {
            a.mailboxes()
                .map(|m| match (m.name().map(crate::headers::one_line), m.address().map(crate::headers::one_line)) {
                    (Some(n), Some(e)) if !n.is_empty() && !e.is_empty() => format!("{n} <{e}>"),
                    (_, Some(e)) => e,
                    (Some(n), None) => n,
                    (None, None) => String::new(),
                })
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
    };
    let head = crate::charset::readable_head(raw);
    let top = MessageParser::default().parse_headers(head.as_ref());
    let top = top.as_ref().unwrap_or(&msg);
    let mut out = String::new();
    for (label, value) in [
        ("From", people(top.from())),
        ("To", people(top.to())),
        ("Cc", people(top.cc())),
        ("Date", top.date().map(|d| d.to_rfc3339()).unwrap_or_default()),
        ("Subject", crate::headers::one_line(top.subject().unwrap_or_default())),
    ] {
        if !value.is_empty() {
            out.push_str(&format!("{label}: {value}\n"));
        }
    }
    let body = body_of(&msg);
    if !body.attachments.is_empty() {
        let names: Vec<String> = body.attachments.iter().map(|a| shown_name(&a.filename)).collect();
        out.push_str(&format!("Attachments: {}\n", names.join(", ")));
    }
    out.push('\n');
    out.push_str(&body.text);
    out
}

/// Every part of a mail that is not a container, decoded, with its name: the text,
/// attachments (text ones too), inline pictures and what is inside forwarded mails.
/// For a virus check before the whole mail is written to disk; parsed once.
pub fn every_file_part(raw: &[u8]) -> Vec<(String, Vec<u8>)> {
    let Some(msg) = MessageParser::default().parse(raw) else { return Vec::new() };
    msg.parts()
        .filter(|p| !p.is_multipart() && !p.is_message())
        .map(|p| {
            let name = match p.attachment_name() {
                Some(name) => name.to_string(),
                None => match p.content_type() {
                    Some(ct) => format!("{}/{} part", ct.ctype(), ct.subtype().unwrap_or("?")).to_ascii_lowercase(),
                    None => "text part".to_string(),
                },
            };
            (name, p.decoded().into_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{AttachmentSource, shown_name};

    #[test]
    fn one_owned_source_serves_multiple_preview_workers() {
        fn shareable<T: Send + Sync>() {}
        shareable::<AttachmentSource>();
        let mail = b"Content-Type: multipart/mixed; boundary=X\r\n\r\n\
                     --X\r\nContent-Type: application/pdf\r\n\r\nfirst\r\n\
                     --X\r\nContent-Type: application/pdf\r\n\r\nsecond\r\n--X--\r\n";
        let files = AttachmentSource::parse(mail.to_vec()).unwrap();
        assert_eq!(files.bytes(1).unwrap(), b"second");
        assert_eq!(files.bytes(0).unwrap(), b"first");
        assert!(files.bytes(2).is_none());
    }

    #[test]
    fn shown_name_strips_bidi_and_zero_width_characters() {
        assert_eq!(shown_name("invoice\u{202E}fdp.exe"), "invoicefdp.exe");
        assert_eq!(shown_name("a\u{200B}b\u{061C}c\u{FEFF}.pdf\n"), "abc.pdf");
    }
}
