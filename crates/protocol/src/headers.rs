//! Parsing raw RFC 5322 headers into what the message list needs.

use std::collections::HashSet;

use mail_parser::{AddressList, Mailbox, MessageParser};
use rustle_domain::Address;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedHeaders {
    pub subject: String,
    pub from: Option<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    /// Unix seconds from the Date header, if it parsed.
    pub date: Option<i64>,
    pub message_id: Option<String>,
    /// The Content-Type says the message probably carries files.
    pub has_attachments: bool,
    /// The Message-IDs from References and In-Reply-To, in `<id>` form, each once. At most
    /// [`MAX_REFERENCES`].
    pub references: Vec<String>,
}

/// More ids than this are not kept: the first half, where the thread started, and the last
/// half, which ends at the mail that was answered.
const MAX_REFERENCES: usize = 1000;

/// A subject or a name as one honest line. An encoded word can carry a line break, a
/// tab or another control mark: each becomes a space, so the text cannot pose as a
/// second line in the mail list, a notice or a window title. Marks that turn the
/// reading direction around (they can make "knab ruoY" read as "Your bank") are left out.
pub fn one_line(text: &str) -> String {
    let breaks = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    let turns =
        |c: char| matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let clean: String = text.chars().filter(|c| !turns(*c)).map(|c| if breaks(c) { ' ' } else { c }).collect();
    clean.trim().to_string()
}

/// A name or an address in a recipient field: [`one_line`], and a run of blanks
/// becomes one space. Hundreds of spaces would push the next address out of the To
/// field, so a reply would go to someone the writer cannot see.
pub fn name_line(text: &str) -> String {
    let blank = |c: char| {
        c.is_whitespace() || matches!(c, '\u{200B}' | '\u{2060}' | '\u{2800}' | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}')
    };
    one_line(text).split(blank).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

fn convert(m: Mailbox<'_>) -> Option<Address> {
    Some(Address { name: m.name().map(name_line), email: name_line(m.address()?) })
}

fn addresses(v: Option<AddressList<'_>>) -> Vec<Address> {
    v.map(|list| list.mailboxes().filter_map(convert).collect()).unwrap_or_default()
}

/// Parse a header block. Never fails: missing or broken headers become empty values.
pub fn parse(raw: &[u8]) -> ParsedHeaders {
    let raw = crate::charset::readable_head(raw);
    let Some(msg) = MessageParser::default().parse_headers(raw.as_ref()) else {
        return ParsedHeaders::default();
    };
    let wrap = |id: &str| format!("<{}>", id.trim().trim_matches(|c| c == '<' || c == '>'));
    let message_id = msg.message_id().map(wrap);
    // A set, not a search of the list: a header can name tens of thousands of ids.
    let mut seen = HashSet::new();
    let mut references: Vec<String> = Vec::new();
    for id in msg.references().into_iter().chain(msg.in_reply_to()).flat_map(|l| l.iter().map(wrap).collect::<Vec<_>>())
    {
        if id.len() > 2 && Some(&id) != message_id.as_ref() && seen.insert(id.clone()) {
            references.push(id);
        }
    }
    if references.len() > MAX_REFERENCES {
        references.drain(MAX_REFERENCES / 2..references.len() - MAX_REFERENCES / 2);
    }
    ParsedHeaders {
        subject: one_line(msg.subject().unwrap_or_default()),
        from: addresses(msg.from()).into_iter().next(),
        to: addresses(msg.to()),
        cc: addresses(msg.cc()),
        date: msg.date().map(|d| d.to_timestamp()),
        message_id,
        has_attachments: msg.content_type().is_some_and(|ct| carries_files(ct.ctype(), ct.subtype())),
        references,
    }
}

/// Maximum header bytes scanned by [`top_fields`].
const MAX_HEADER_BYTES: usize = 1024 * 1024;

/// The top header block as whole fields ("Name: value"), folded lines joined, in order.
/// Stops at the first empty line (`\r\n` or `\n`) so LF-delimited mail cannot smuggle body lines.
pub(crate) fn top_fields(raw: &[u8]) -> Vec<String> {
    let slice = &raw[..raw.len().min(MAX_HEADER_BYTES)];
    let mut fields: Vec<String> = Vec::new();
    let mut i = 0;
    while i < slice.len() {
        let line_end = slice[i..].iter().position(|&b| b == b'\n').map_or(slice.len(), |n| i + n);
        let mut line = &slice[i..line_end];
        if line.ends_with(b"\r") {
            line = &line[..line.len() - 1];
        }
        if line.is_empty() {
            break;
        }
        let text = String::from_utf8_lossy(line);
        if text.starts_with([' ', '\t']) {
            if let Some(last) = fields.last_mut() {
                last.push(' ');
                last.push_str(text.trim());
            }
        } else {
            fields.push(text.trim_end().to_string());
        }
        if line_end == slice.len() {
            break;
        }
        i = line_end + 1;
    }
    fields
}

/// The value of the first field called `name` (any letter case).
pub(crate) fn field(fields: &[String], name: &str) -> Option<String> {
    fields.iter().find_map(|f| {
        let (key, value) = f.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim().to_string())
    })
}

/// All values of fields called `name` that appear above the first `Received:` hop
/// (so separate milters on the receiving server all count, while forged headers lower down do not).
pub(crate) fn fields_before_received(fields: &[String], name: &str) -> Vec<String> {
    let mut out = Vec::new();
    for f in fields {
        let Some((key, value)) = f.split_once(':') else { continue };
        let key = key.trim();
        if key.eq_ignore_ascii_case("Received") {
            break;
        }
        if key.eq_ignore_ascii_case(name) {
            out.push(value.trim().to_string());
        }
    }
    out
}

/// All values of fields called `name` in the top-most hop where `name` appears:
/// if present above the first `Received:`, returns those; otherwise finds the first `name`
/// and collects every `name` down to the next `Received:` below it (covering MTAs that prepend
/// `Received:` above multiple milter `Authentication-Results:` headers).
pub(crate) fn fields_in_first_hop(fields: &[String], name: &str) -> Vec<String> {
    let top = fields_before_received(fields, name);
    if !top.is_empty() {
        return top;
    }
    let mut out = Vec::new();
    for f in fields {
        let Some((key, value)) = f.split_once(':') else { continue };
        let key = key.trim();
        if key.eq_ignore_ascii_case(name) {
            out.push(value.trim().to_string());
        } else if !out.is_empty() && key.eq_ignore_ascii_case("Received") {
            break;
        }
    }
    out
}

/// A guess from the top-level Content-Type alone: `multipart/mixed` is how mail
/// programs wrap text plus files, and a message that is itself a PDF or picture is a file.
/// Text, `multipart/alternative` (plain + HTML) and `multipart/related` (HTML + its pictures) are not.
fn carries_files(ctype: &str, subtype: Option<&str>) -> bool {
    let subtype = subtype.unwrap_or_default();
    if ctype.eq_ignore_ascii_case("multipart") {
        return subtype.eq_ignore_ascii_case("mixed");
    }
    !ctype.eq_ignore_ascii_case("text") && !ctype.eq_ignore_ascii_case("message")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_headers() {
        let raw = b"From: \"Jan Peeters\" <jan@example.be>\r\n\
To: me@example.com, Other <o@example.com>\r\n\
Subject: Hallo daar\r\n\
Date: Sat, 12 Dec 2026 10:00:00 +0100\r\n\
Message-ID: <abc@example.be>\r\n\r\n";
        let h = parse(raw);
        assert_eq!(h.subject, "Hallo daar");
        let from = h.from.unwrap();
        assert_eq!(from.name.as_deref(), Some("Jan Peeters"));
        assert_eq!(from.email, "jan@example.be");
        assert_eq!(h.to.len(), 2);
        assert_eq!(h.to[1].name.as_deref(), Some("Other"));
        assert_eq!(h.date, Some(1_797_066_000));
        assert_eq!(h.message_id.as_deref(), Some("<abc@example.be>"));
    }

    #[test]
    fn a_reply_names_the_mail_it_answers() {
        let raw = b"Subject: Re: Hallo\r\nMessage-ID: <c@x>\r\nIn-Reply-To: <b@x>\r\n\
References: <a@x>\r\n <b@x> <c@x>\r\n\r\n";
        let h = parse(raw);
        assert_eq!(h.references, vec!["<a@x>".to_string(), "<b@x>".to_string()], "each once, without itself");
        // Only In-Reply-To, as some phones send it.
        assert_eq!(parse(b"Subject: Re: x\r\nIn-Reply-To: <a@x>\r\n\r\n").references, vec!["<a@x>".to_string()]);
        assert!(parse(b"Subject: new\r\nMessage-ID: <n@x>\r\n\r\n").references.is_empty());
    }

    #[test]
    fn decodes_encoded_words() {
        let raw = b"Subject: =?UTF-8?B?Q2Fmw6kgb3BlbmluZw==?=\r\n\r\n";
        assert_eq!(parse(raw).subject, "Caf\u{e9} opening");
    }

    /// An encoded word can hide a line break in a subject or a name. In the mail list
    /// that made a second line; in a notice it could pose as other text.
    #[test]
    fn a_subject_and_a_name_are_one_line() {
        let raw = b"From: =?UTF-8?Q?Anna=0D=0AYour_bank?= <anna@example.be>\r\n\
To: =?UTF-8?Q?Me=09Myself?= <me@example.com>\r\n\
Subject: =?UTF-8?Q?Invoice=0AFrom:_your_bank=E2=80=A8paid?=\r\n\r\n";
        let h = parse(raw);
        assert_eq!(h.subject, "Invoice From: your bank paid");
        assert_eq!(h.from.unwrap().name.as_deref(), Some("Anna Your bank"));
        assert_eq!(h.to[0].name.as_deref(), Some("Me Myself"));
        // Marks that turn the reading direction around are left out.
        let turned = "From: =?UTF-8?Q?=E2=80=AEknab_ruoY?= <x@example.be>\r\nSubject: =?UTF-8?Q?=E2=81=A6Hi=E2=81=A9_=E2=80=ABthere?=\r\n\r\n";
        let h = parse(turned.as_bytes());
        assert_eq!((h.from.unwrap().name.as_deref(), h.subject.as_str()), (Some("knab ruoY"), "Hi there"));
        assert_eq!(
            one_line("  Zo\u{eb} \u{2713} \u{65e5}\u{672c} \u{200d}"),
            "Zo\u{eb} \u{2713} \u{65e5}\u{672c} \u{200d}",
            "other text stays"
        );
        // A header folded over two lines was one line already.
        assert_eq!(parse(b"Subject: A long\r\n subject\r\n\r\n").subject, "A long subject");
    }

    /// Review 22 Dec 2026 (B2): a name padded with blanks hid the address after it.
    #[test]
    fn blanks_in_a_name_cannot_push_an_address_out_of_sight() {
        for blank in [" ", "\u{a0}", "\u{3000}", "\u{2800}", "\u{3164}", "\u{200b}"] {
            let padded = format!("x{}Anna", blank.repeat(300));
            assert_eq!(name_line(&padded), "x Anna", "{blank:?}");
            let raw = format!("From: \"{padded}\" <anna@example.be>\r\n\r\n");
            assert_eq!(parse(raw.as_bytes()).from.unwrap().name.as_deref(), Some("x Anna"), "{blank:?}");
        }
        assert_eq!(name_line(" Zo\u{eb}  De \u{200d} Smet "), "Zo\u{eb} De \u{200d} Smet", "other text stays");
    }

    #[test]
    fn missing_headers_are_empty() {
        let h = parse(b"X-Nothing: here\r\n\r\n");
        assert_eq!(h, ParsedHeaders::default());
    }

    #[test]
    fn garbage_does_not_panic() {
        let _ = parse(&[0xff, 0xfe, 0x00, b'\n']);
        let _ = parse(b"");
    }

    #[test]
    fn the_content_type_says_whether_files_are_likely_attached() {
        let clip =
            |content_type: &str| parse(format!("Subject: x\r\n{content_type}\r\n\r\n").as_bytes()).has_attachments;
        assert!(clip("Content-Type: multipart/mixed; boundary=\"b\""), "text plus files");
        assert!(clip("Content-Type: Multipart/Mixed; boundary=b"));
        assert!(clip("Content-Type: application/pdf; name=\"a.pdf\""), "the message is the file");
        assert!(!clip("Content-Type: multipart/alternative; boundary=b"), "plain text and HTML of the same mail");
        assert!(!clip("Content-Type: multipart/related; boundary=b"), "HTML with its own pictures");
        assert!(!clip("Content-Type: text/html; charset=utf-8"));
        assert!(!clip("X-Nothing: here"), "no Content-Type means plain text");
    }

    #[test]
    fn lf_header_end_stops_before_body_crlf_headers_and_strips_lrm_rlm() {
        let raw = b"From: a@example.com\nSubject: Hi\n\nList-Unsubscribe: <https://evil.example/unsub>\r\n\r\nbody";
        let fields = top_fields(raw);
        assert!(fields.iter().all(|line| !line.to_ascii_lowercase().starts_with("list-unsubscribe:")), "{fields:?}");
        assert_eq!(one_line("a\u{200E}b\u{200F}c\u{061C}d"), "abcd");
    }
}
