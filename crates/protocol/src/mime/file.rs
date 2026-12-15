//! Mail files (`.eml`) as plain text to read, and file names made safe to show.

use mail_parser::MessageParser;

use super::body_of;

/// A file name as it may be shown: no control characters and no marks that turn the
/// writing direction, so `invoice\u{202E}fdp.exe` cannot pass for a PDF.
pub fn shown_name(name: &str) -> String {
    name.chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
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
                .map(|m| match (m.name(), m.address()) {
                    (Some(n), Some(e)) if !n.trim().is_empty() => format!("{} <{e}>", n.trim()),
                    (_, Some(e)) => e.to_string(),
                    (Some(n), None) => n.to_string(),
                    (None, None) => String::new(),
                })
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
    };
    let mut out = String::new();
    for (label, value) in [
        ("From", people(msg.from())),
        ("To", people(msg.to())),
        ("Cc", people(msg.cc())),
        ("Date", msg.date().map(|d| d.to_rfc3339()).unwrap_or_default()),
        ("Subject", msg.subject().unwrap_or_default().to_string()),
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
