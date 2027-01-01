//! Turning a raw message into something readable: styled paragraphs, plain
//! text for quoting and search, and a list of real attachments.

use std::borrow::Cow;
use std::collections::HashMap;

use mail_parser::{Charset, Message, MessageParser, MessagePart, PartKind};
use rustle_domain::{Address, AttachmentInfo, BodyLine, MessageBody, OutgoingAttachment};

mod body;
mod file;
mod html;
mod pictures;
mod text;
pub use file::{AttachmentSource, eml_as_text, every_file_part, shown_name};
use html::html_lines;
use pictures::Pictures;
use text::{MAX_LINES, cap_lines, plain_lines, tidy};

/// Parse a full message. Never fails: unreadable input gives the raw bytes as text.
pub fn parse_body(raw: &[u8]) -> MessageBody {
    let read = || match MessageParser::default().parse(raw) {
        Some(msg) => with_header_checks(raw, body_of(&msg)),
        None => unreadable(raw),
    };
    guarded(raw, read, |body| body)
}

/// Shown in place of a mail that could not be read at all.
const NOT_READ: &str = "[Rustle could not read this mail.]";

/// Runs the reading of one mail. A panic in it (a library that trips over the mail) is
/// caught here: the mail is shown as one line that says so, and the program goes on.
fn guarded<T>(raw: &[u8], read: impl FnOnce() -> T, instead: impl FnOnce(MessageBody) -> T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)) {
        Ok(out) => out,
        Err(_) => {
            tracing::error!(bytes = raw.len(), "reading a mail failed, showing a note in its place");
            let span = rustle_domain::Span { text: NOT_READ.to_string(), ..Default::default() };
            let line = BodyLine { spans: vec![span], ..Default::default() };
            instead(MessageBody { text: NOT_READ.to_string(), lines: vec![line], ..Default::default() })
        }
    }
}

/// A message unpacked for reading: its text, and the pictures that came inside it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpenedMail {
    pub body: MessageBody,
    /// Pictures the text shows from the mail itself: (the `cid:` address as the text
    /// has it, mime type, bytes).
    pub inline: Vec<(String, String, Vec<u8>)>,
    /// Attached pictures up to the preview limit: (attachment index, mime type, bytes).
    pub attached: Vec<(usize, String, Vec<u8>)>,
    /// The mail's own HTML as a page that is safe to show in a web view ("original look").
    /// `None` for a mail without an HTML part.
    pub original: Option<OriginalPage>,
    /// The receiving server checked the sender and could not confirm the From line
    /// ([`crate::scam::sender_unconfirmed`]).
    pub sender_unconfirmed: bool,
}

/// A mail's own HTML, made safe (see [`crate::original::safe_page`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OriginalPage {
    pub html: String,
    /// The pictures the page asks for, as the mail names them (`cid:…`, `https://…`).
    pub pictures: Vec<String>,
    /// Pre-extracted map of normalized link URL -> shown texts (anchor text and img/area alt).
    pub links: HashMap<String, Vec<String>>,
    /// The mail's HTML could not be made safe, so there is no page to show.
    pub refused: bool,
}

/// Per-part and total memory ceilings for decoded inline `cid:` images when opening one mail.
pub(crate) const MAX_INLINE_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_INLINE_TOTAL_BYTES: usize = 32 * 1024 * 1024;
const MAX_ALIASES_PER_CID: usize = 4;
/// Previews of attached pictures for one mail: at most this many, and this many bytes together.
const MAX_PREVIEWS: usize = 24;
const MAX_PREVIEW_TOTAL_BYTES: usize = 64 * 1024 * 1024;

/// The HTML parts of a mail as they arrived (kept within the reading limits), if it has any.
pub(crate) fn html_parts(raw: &[u8]) -> Option<Vec<String>> {
    guarded(raw, || MessageParser::default().parse(raw).and_then(|msg| body::read(&msg).1), |_| None)
}

/// Everything the reading pane needs from a message, with one pass over it.
/// Attached pictures over `preview_limit` bytes are left out.
pub fn open_mail(raw: &[u8], preview_limit: usize) -> OpenedMail {
    guarded(raw, || opened(raw, preview_limit), |body| OpenedMail { body, ..OpenedMail::default() })
}

fn opened(raw: &[u8], preview_limit: usize) -> OpenedMail {
    let Some(msg) = MessageParser::default().parse(raw) else {
        return OpenedMail { body: unreadable(raw), ..OpenedMail::default() };
    };
    let (body, html) = body::read(&msg);
    let mut body = with_header_checks(raw, body);
    let mut inline: Vec<(String, String, Vec<u8>)> = Vec::new();
    let mut seen_srcs: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut alias_counts: HashMap<String, usize> = HashMap::new();
    let mut inline_total = 0usize;
    let mut pictures: Option<Pictures<'_>> = None;
    let mut collect_inline = |src: &str, inline: &mut Vec<_>| {
        let Some(canon) = canonical_cid(src) else { return };
        if !seen_srcs.insert(src.to_string()) {
            return;
        }
        let count = alias_counts.entry(canon.clone()).or_insert(0);
        if *count >= MAX_ALIASES_PER_CID {
            return;
        }
        if let Some((mime, data)) = pictures.get_or_insert_with(|| Pictures::of(&msg)).get(&canon)
            && inline_total.saturating_add(data.len()) <= MAX_INLINE_TOTAL_BYTES
        {
            inline_total += data.len();
            *count += 1;
            inline.push((src.to_string(), mime, data));
        }
    };
    let mut missing = std::collections::HashSet::new();
    for image in body.lines.iter().filter_map(|line| line.image.as_ref()) {
        collect_inline(&image.src, &mut inline);
        if !image.alt.is_empty() && image.src.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("cid:")) {
            missing.insert(image.src.as_str());
        }
    }
    let candidates =
        inline.iter().filter(|(src, _, _)| missing.contains(src.as_str())).map(|(src, _, data)| (src.as_str(), data));
    // Collected sources keep their image and alt unless verification found them unusable.
    let unusable: Vec<_> = crate::original::unusable_cids(candidates).collect();
    for (src, _, _) in &inline {
        missing.remove(src.as_str());
    }
    missing.extend(unusable);
    let original = html.map(|mut parts| {
        if !missing.is_empty() {
            for part in &mut parts {
                crate::original::show_missing_alts(part, &missing);
            }
        }
        crate::original::safe_parts(&parts)
    });
    if let Some(page) = &original {
        crate::scam::add_page_link_signs(&mut body.scam, &page.links);
    }
    // The page can show pictures of the mail that the text view leaves out.
    for src in original.iter().flat_map(|page| &page.pictures) {
        collect_inline(src, &mut inline);
    }
    // Previews of attached pictures: a few, within a total, and each part found in one pass.
    let parts: Vec<_> = file_parts(&msg).collect();
    let mut attached_total = 0usize;
    let attached = body
        .attachments
        .iter()
        .filter(|a| a.mime.starts_with("image/") && a.size <= preview_limit)
        .filter_map(|a| {
            let part = parts.get(a.index)?;
            // A mixed message can carry the same photo inline and as an attachment.
            // Keep the downloadable file but don't spend a second preview slot on it.
            if let Some(cid) = part.content_id() {
                let key = cid.trim().trim_matches(['<', '>']).trim().to_ascii_lowercase();
                if alias_counts.get(&key).is_some_and(|count| *count > 0) {
                    return None;
                }
            }
            let data = part.decoded();
            attached_total = attached_total.saturating_add(data.len());
            (attached_total <= MAX_PREVIEW_TOTAL_BYTES).then(|| (a.index, a.mime.clone(), data.into_owned()))
        })
        .take(MAX_PREVIEWS)
        .collect();
    OpenedMail { body, inline, attached, original, sender_unconfirmed: crate::scam::sender_unconfirmed(raw) }
}

/// Adds what the top headers say: how to unsubscribe, and the scam checks (which also
/// look at the links of the finished body).
fn with_header_checks(raw: &[u8], body: MessageBody) -> MessageBody {
    let fields = crate::headers::top_fields(raw);
    let head = crate::charset::readable_head(raw);
    let msg = MessageParser::default().parse_headers(head.as_ref());
    let from = msg.as_ref().and_then(|m| m.from()).and_then(|list| list.mailboxes().next()).and_then(|m| {
        Some(Address { name: m.name().map(crate::headers::name_line), email: crate::headers::name_line(m.address()?) })
    });
    let cc = msg
        .as_ref()
        .and_then(|m| m.cc())
        .into_iter()
        .flat_map(|list| list.mailboxes())
        .filter_map(|m| {
            let email = crate::headers::name_line(m.address()?);
            (!email.is_empty()).then(|| Address { name: m.name().map(crate::headers::name_line), email })
        })
        .collect();
    let mut body = MessageBody { cc, unsubscribe: crate::unsubscribe::from_fields(&fields), ..body };
    body.scam = crate::scam::signs_with(&fields, from.as_ref(), &body);
    body
}

/// The text of a text part. One that names no character set, or one nobody knows,
/// is read as [`crate::charset::unnamed`] says when its bytes are not UTF-8.
fn text_of<'a>(part: &MessagePart<'a>) -> Option<Cow<'a, str>> {
    let text = part.text()?;
    let named = || part.content_type().and_then(|ct| ct.attribute("charset"));
    if text.contains(char::REPLACEMENT_CHARACTER)
        && named().and_then(|label| Charset::from_label(label.as_bytes())).is_none()
        && let Some(western) = crate::charset::unnamed(&part.decoded())
    {
        return Some(Cow::Owned(western));
    }
    Some(text)
}

/// The name a part gives its file. One written as 8-bit bytes with no character set
/// is read like the other headers (see [`crate::charset::readable_head`]).
fn name_of<'a>(part: &MessagePart<'a>) -> Option<Cow<'a, str>> {
    let name = part.attachment_name()?;
    if name.contains(char::REPLACEMENT_CHARACTER) {
        let head = crate::charset::readable_head(part.raw_headers());
        let again = MessageParser::default().parse_headers(head.as_ref());
        if let Some(read) = again.as_ref().and_then(|m| m.attachment_name()) {
            return Some(Cow::Owned(read.to_string()));
        }
    }
    Some(Cow::Borrowed(name))
}

fn unreadable(raw: &[u8]) -> MessageBody {
    from_lines(plain_lines(&String::from_utf8_lossy(raw)), false, Vec::new())
}

fn body_of(msg: &Message<'_>) -> MessageBody {
    body::read(msg).0
}

/// The calendar text of a meeting invitation, answer or cancellation in the mail.
/// A plain event file someone attached (no METHOD line) is not one.
fn invite_in(msg: &Message<'_>) -> Option<String> {
    msg.parts().find_map(|part| {
        let ct = part.content_type()?;
        let kind = format!("{}/{}", ct.ctype(), ct.subtype().unwrap_or("")).to_ascii_lowercase();
        if kind != "text/calendar" && kind != "application/ics" {
            return None;
        }
        let text = match text_of(&part) {
            Some(text) => text.into_owned(),
            None => String::from_utf8_lossy(&part.decoded()).into_owned(),
        };
        text.lines().any(|l| l.trim_end().to_ascii_uppercase().starts_with("METHOD:")).then_some(text)
    })
}

fn from_lines(mut lines: Vec<BodyLine>, from_html: bool, attachments: Vec<AttachmentInfo>) -> MessageBody {
    cap_lines(&mut lines);
    let lines = tidy(lines);
    let text = lines
        .iter()
        .map(|l| match l.quote {
            0 => l.text(),
            q => format!("{} {}", ">".repeat(q as usize), l.text()).trim_end().to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    MessageBody { text, lines, from_html, attachments, ..Default::default() }
}

/// Keep attachment indices stable. Media in multipart/mixed can belong only to
/// the RFC 8621 body lists, so append those parts exactly once. Every reader,
/// preview, scanner and forward must use this same sequence.
fn file_parts<'a>(msg: &'a Message<'a>) -> impl Iterator<Item = MessagePart<'a>> + use<'a> {
    let media = msg
        .html_body()
        .chain(msg.text_body().filter(|p| !p.in_html_body()))
        .filter(|p| !p.is_attachment() && p.content_type().is_some_and(|ct| ct.ctype().eq_ignore_ascii_case("image")));
    msg.attachments().chain(media)
}

fn real_attachments<'a>(msg: &'a Message<'a>) -> impl Iterator<Item = (usize, MessagePart<'a>)> + use<'a> {
    file_parts(msg).enumerate().filter(|(_, p)| !is_inline_image(p))
}

fn is_inline_image(part: &MessagePart<'_>) -> bool {
    // Related resources are part of the HTML. A Content-ID alone does not turn
    // a separate photograph into a decoration, even when it has no filename.
    part.content_type().is_some_and(|ct| ct.ctype().eq_ignore_ascii_case("image"))
        && part.parent().is_some_and(|p| p.is_content_type("multipart", "related"))
        && !part.content_disposition().is_some_and(|d| d.ctype().eq_ignore_ascii_case("attachment"))
        && (part.content_id().is_some() || part.is_inline())
}

fn mime_of(part: &MessagePart<'_>) -> String {
    part.content_type()
        .map(|ct| match ct.subtype() {
            Some(sub) => format!("{}/{}", ct.ctype(), sub).to_ascii_lowercase(),
            None => ct.ctype().to_ascii_lowercase(),
        })
        .unwrap_or_else(|| "application/octet-stream".into())
}

/// A file extension for a MIME type, for attachments that come without a name.
/// The MIME type for a file name, from its extension. Unknown types are sent as
/// plain bytes (`application/octet-stream`), which every mail program accepts.
pub fn mime_for_name(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "heic" => "image/heic",
        "pdf" => "application/pdf",
        "html" | "htm" => "text/html",
        "txt" | "log" | "md" => "text/plain",
        "ics" => "text/calendar",
        "csv" => "text/csv",
        "json" => "application/json",
        "xml" => "application/xml",
        "zip" => "application/zip",
        "7z" => "application/x-7z-compressed",
        "eml" => "message/rfc822",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "stl" => "model/stl",
        "3mf" => "model/3mf",
        _ => "application/octet-stream",
    }
}

fn extension_for(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" | "image/jpg" | "image/pjpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/bmp" => "bmp",
        "application/pdf" => "pdf",
        "text/html" => "html",
        "text/plain" => "txt",
        "text/calendar" | "application/ics" => "ics",
        "text/csv" => "csv",
        "application/zip" | "application/x-zip-compressed" => "zip",
        "message/rfc822" => "eml",
        "application/msword" => "doc",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/vnd.ms-excel" => "xls",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        _ => "bin",
    }
}

fn attachment_list(msg: &Message<'_>) -> Vec<AttachmentInfo> {
    real_attachments(msg)
        .map(|(index, part)| {
            let mime = mime_of(&part);
            let name = name_of(&part);
            let filename = match name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                Some(n) => n.to_string(),
                None => format!("attachment-{}.{}", index + 1, extension_for(&mime)),
            };
            AttachmentInfo { index, filename, mime, size: part.decoded_len() }
        })
        .collect()
}

fn is_shown_image(src: &str) -> bool {
    let s = src.to_ascii_lowercase();
    s.starts_with("cid:") || s.starts_with("https://") || s.starts_with("http://")
}

/// Canonicalize a `cid:` URI (case-insensitive scheme, RFC 2392 percent-decoding,
/// at most one outer `<...>` pair stripped, lowercased). Returns `None` for non-`cid:` URIs.
fn canonical_cid(src: &str) -> Option<String> {
    let rest = src.trim();
    if !rest.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("cid:")) {
        return None;
    }
    let bytes = percent_decode_bytes(&rest[4..]);
    let decoded = String::from_utf8(bytes).unwrap_or_else(|_| rest[4..].to_string());
    let trimmed = decoded.trim();
    let inner = trimmed.strip_prefix('<').and_then(|s| s.strip_suffix('>')).unwrap_or(trimmed).trim();
    (!inner.is_empty()).then(|| inner.to_ascii_lowercase())
}

/// Percent-encoded CID names and data URLs use the same byte escapes.
pub(crate) fn percent_decode_bytes(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// The picture sent with the message under `Content-ID: <cid>`, as (mime type, bytes).
pub fn inline_image(raw: &[u8], cid: &str) -> Option<(String, Vec<u8>)> {
    let canon = canonical_cid(cid).unwrap_or_else(|| {
        let t = cid.trim();
        t.strip_prefix('<').and_then(|s| s.strip_suffix('>')).unwrap_or(t).trim().to_ascii_lowercase()
    });
    Pictures::of(&MessageParser::default().parse(raw)?).get(&canon)
}

/// [`inline_image`] for many names of one mail, which is read only once.
pub(crate) fn with_inline_images<T>(raw: &[u8], f: impl FnOnce(&dyn Fn(&str) -> Option<(String, Vec<u8>)>) -> T) -> T {
    let msg = MessageParser::default().parse(raw);
    let pictures = msg.as_ref().map(Pictures::of);
    f(&|cid| pictures.as_ref()?.get(&canonical_cid(cid)?))
}

fn is_web_link(url: &str) -> bool {
    // A browser drops tabs and line breaks inside an address (`ht&#9;tp:`), so the checks do too.
    let u: String = url.trim().chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
    let u = u.to_ascii_lowercase();
    u.starts_with("http://") || u.starts_with("https://") || u.starts_with("mailto:")
}

/// The decoded bytes of attachment number `index`.
pub fn attachment_bytes(raw: &[u8], index: usize) -> Option<Vec<u8>> {
    let msg = MessageParser::default().parse(raw)?;
    file_parts(&msg).nth(index).map(|p| p.decoded().into_owned())
}

/// The real attachments with their bytes, for forwarding. Related HTML resources are left out.
pub fn all_attachments(raw: &[u8]) -> Vec<OutgoingAttachment> {
    let Some(msg) = MessageParser::default().parse(raw) else { return Vec::new() };
    let infos = attachment_list(&msg);
    real_attachments(&msg)
        .zip(infos)
        .map(|((_, part), info)| OutgoingAttachment {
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
    pub in_reply_to: Option<String>,
    /// Where replies should go, if the sender asked for somewhere other than From.
    pub reply_to: Vec<String>,
    pub cc: Vec<String>,
}

/// Validate an RFC 5322 Message-ID token: printable non-whitespace ASCII only, no inner angle brackets.
fn clean_message_id(id: &str) -> Option<String> {
    let inner = id.trim().trim_matches(|c| c == '<' || c == '>');
    let valid = !inner.is_empty()
        && inner.len() <= 998
        && inner.bytes().all(|b| (0x21..=0x7E).contains(&b) && !matches!(b, b'<' | b'>'));
    valid.then(|| format!("<{inner}>"))
}

pub fn thread_info(raw: &[u8]) -> ThreadInfo {
    let head = crate::charset::readable_head(raw);
    let Some(msg) = MessageParser::default().parse_headers(head.as_ref()) else { return ThreadInfo::default() };
    let list = |a: Option<mail_parser::AddressList<'_>>| -> Vec<String> {
        a.map(|a| {
            a.mailboxes()
                .filter_map(|m| {
                    let email = crate::headers::name_line(m.address()?);
                    if email.is_empty() {
                        return None;
                    }
                    Some(match m.name().map(crate::headers::name_line) {
                        Some(n) if !n.is_empty() && !n.eq_ignore_ascii_case(&email) => {
                            if n.chars().any(|c| {
                                matches!(c, ',' | ';' | '@' | '<' | '>' | '"' | '\\' | ':' | '(' | ')' | '[' | ']')
                            }) {
                                format!("\"{}\" <{email}>", n.replace(['"', '\\'], "'"))
                            } else {
                                format!("{n} <{email}>")
                            }
                        }
                        _ => email,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
    };
    ThreadInfo {
        message_id: msg.message_id().and_then(clean_message_id),
        references: msg.references().map(|l| l.iter().filter_map(clean_message_id).collect()).unwrap_or_default(),
        in_reply_to: msg.in_reply_to().and_then(|l| l.iter().find_map(clean_message_id)),
        reply_to: list(msg.reply_to()),
        cc: list(msg.cc()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review 22 Dec 2026 (A1): a panic while reading a mail ended the whole program,
    /// and did so again at every start. Now that one mail shows a note in its place.
    #[test]
    fn a_panic_while_reading_a_mail_becomes_a_note_in_that_mail() {
        let body = guarded(b"raw", || -> MessageBody { panic!("a library tripped over the mail") }, |body| body);
        assert_eq!(body.text, NOT_READ);
        assert_eq!(body.lines.len(), 1);
        assert_eq!(body.lines[0].spans[0].text, NOT_READ);
        let fine = guarded(b"raw", || 7, |_| 0);
        assert_eq!(fine, 7, "a mail that reads fine is passed on as it is");
    }

    #[test]
    fn a_mail_file_reads_as_text() {
        let text = eml_as_text(MULTI);
        assert!(text.starts_with("From: a@b.c\nSubject: pics\nAttachments: kitten.jpg\n\n"), "{text}");
        assert!(text.ends_with("HTML version"), "{text}");
        assert_eq!(eml_as_text(b""), "This file is not a mail Rustle can read.");
        assert_eq!(shown_name("invoice\u{202E}fdp.exe\r\n"), "invoicefdp.exe");
    }

    const PLAIN: &[u8] = b"From: a@b.c\r\nSubject: hi\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHallo,\r\n\r\n\r\n\r\nTot zaterdag!\r\n";

    const MULTI: &[u8] = b"From: a@b.c\r\nSubject: pics\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"XX\"\r\n\r\n\
--XX\r\nContent-Type: multipart/alternative; boundary=\"YY\"\r\n\r\n\
--YY\r\nContent-Type: text/plain\r\n\r\nPlain version\r\n\
--YY\r\nContent-Type: text/html\r\n\r\n<p>HTML <b>version</b></p>\r\n\
--YY--\r\n\
--XX\r\nContent-Type: image/jpeg\r\nContent-Disposition: attachment; filename=\"kitten.jpg\"\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8ga2l0dGVu\r\n\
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
    fn prefers_html_over_plain_and_lists_attachments() {
        let b = parse_body(MULTI);
        assert_eq!(b.text, "HTML version");
        assert!(b.from_html);
        assert!(b.lines[0].spans.iter().any(|s| s.bold && s.text == "version"));
        assert_eq!(b.attachments.len(), 1);
        let a = &b.attachments[0];
        assert_eq!((a.filename.as_str(), a.mime.as_str(), a.size), ("kitten.jpg", "image/jpeg", 12));
        assert_eq!(attachment_bytes(MULTI, 0).unwrap(), b"hello kitten");
        assert!(attachment_bytes(MULTI, 1).is_none());
    }

    #[test]
    fn html_only_becomes_readable_text() {
        let b = parse_body(HTML_ONLY);
        assert!(b.from_html);
        assert_eq!(b.text, "Factuur\n\nBedrag: 64,50\n\nBekijk");
        assert!(b.lines[0].heading);
        let link = b.lines[4].spans.iter().find(|s| s.link.is_some()).unwrap();
        assert_eq!((link.text.as_str(), link.link.as_deref()), ("Bekijk", Some("https://telenet.be")));
    }

    /// A made-up order mail in the shape shops send them: layout tables around a table
    /// with one row per order line, extras under it, and the totals.
    const ORDER_MAIL: &str = r#"<html><head><style>.small { font-size: 12px }</style></head><body>
<table width="100%"><tr><td align="center">
  <table width="600">
    <tr><td><h1>Your order's been received</h1></td></tr>
    <tr><td><p>Great news! The Soup Corner has received your order. Do you have questions or comments about your order? Please call the shop.</p></td></tr>
    <tr><td>
      <table width="100%">
        <tr><td width="30"><p>1</p></td><td><p><b>Soup of the day</b></p></td><td align="right"><p>&euro;4.50</p></td></tr>
        <tr><td></td><td colspan="2"><p class="small">Extra bread</p></td></tr>
        <tr><td></td><td colspan="2"><p class="small">Extra bread</p></td></tr>
        <tr><td width="30"><p>2</p></td><td><p><b>Cheese toast</b></p></td><td align="right"><p>&euro;7.00</p></td></tr>
        <tr><td></td><td colspan="2"><p class="small">No sauce</p></td></tr>
      </table>
    </td></tr>
    <tr><td>
      <table width="100%">
        <tr><td>Subtotal:</td><td align="right">&euro;11.50</td></tr>
        <tr><td>Delivery:</td><td align="right">&euro;3.00</td></tr>
        <tr><td><b>Total:</b></td><td align="right"><b>&euro;14.50</b></td></tr>
      </table>
    </td></tr>
  </table>
</td></tr></table>
</body></html>"#;

    #[test]
    fn a_mail_with_many_attached_pictures_gets_a_few_previews() {
        let mut raw = String::from(
            "Content-Type: multipart/mixed; boundary=\"B\"\r\n\r\n--B\r\nContent-Type: text/plain\r\n\r\nHi\r\n",
        );
        for i in 0..60 {
            raw.push_str(&format!(
                "--B\r\nContent-Type: image/png\r\nContent-Disposition: attachment; filename=\"p{i}.png\"\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n"
            ));
        }
        raw.push_str("--B--\r\n");
        let opened = open_mail(raw.as_bytes(), 1_000_000);
        assert_eq!(opened.body.attachments.len(), 60);
        assert_eq!(opened.attached.len(), MAX_PREVIEWS);
        assert_eq!(opened.attached[3].2, b"hello", "each preview is its own part");
    }

    /// Jeroen, Dec 2026: next to Thunderbird, Rustle lost the logo, the layout and the tables.
    /// Opening a mail also gives its own HTML as a safe page; a text mail has none.
    #[test]
    fn opening_a_mail_gives_its_own_html_as_a_safe_page() {
        let raw = format!("Content-Type: text/html; charset=utf-8\r\n\r\n{ORDER_MAIL}\r\n");
        let opened = open_mail(raw.as_bytes(), 1_000_000);
        let page = opened.original.expect("an HTML mail has a page").html;
        assert!(page.contains("<h1>Your order's been received</h1>") && page.contains("<td align=\"right\">"));
        assert!(page.contains(".small { font-size: 12px }"), "the mail's own styles are kept");
        assert!(opened.body.from_html);

        let plain = b"Content-Type: text/plain; charset=utf-8\r\n\r\nJust <b>text</b>, no page.\r\n";
        assert_eq!(open_mail(plain, 1_000_000).original, None, "plain text: nothing to show as a page");
        let both = open_mail(&fixture("both_parts.eml"), 1_000_000);
        assert!(both.original.is_some_and(|p| p.html.contains("</html>")), "text and HTML: the HTML part");
        let inline = open_mail(&fixture("inline_images.eml"), 1_000_000);
        let page = inline.original.unwrap();
        for (src, ..) in &inline.inline {
            assert!(page.html.contains(&crate::original::picture_address(src)), "{src} is asked from the app");
            assert!(page.pictures.contains(src));
        }
        assert!(!inline.inline.is_empty() && !page.html.contains("src=\"cid:"));

        // A picture of the mail that only the page shows (here one that the mail's styles
        // show on a narrow screen only) is unpacked too. A tracking pixel is not asked for.
        let raw = b"MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"R\"\r\n\r\n\
--R\r\nContent-Type: text/html\r\n\r\n<style>.phone{display:none}</style><p>Hi</p>\
<img src=\"cid:dot@x\" width=\"2\" height=\"2\"><div class=\"phone\"><img src=\"cid:small@x\" width=\"80\"></div>\
<img src=\"cid:logo@x\" width=\"80\"><img src=\"https://t.example/o.gif\" width=\"1\" height=\"1\">\r\n\
--R\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n\
--R\r\nContent-Type: image/png\r\nContent-ID: <small@x>\r\nContent-Transfer-Encoding: base64\r\n\r\nc21hbGw=\r\n\
--R\r\nContent-Type: image/gif\r\nContent-ID: <dot@x>\r\nContent-Transfer-Encoding: base64\r\n\r\nZG90\r\n--R--\r\n";
        let opened = open_mail(raw, 1_000_000);
        let shown: Vec<&str> =
            opened.body.lines.iter().filter_map(|l| l.image.as_ref()).map(|i| i.src.as_str()).collect();
        assert_eq!(shown, vec!["cid:logo@x"], "the text view shows the logo only");
        assert_eq!(opened.original.unwrap().pictures, vec!["cid:small@x", "cid:logo@x"]);
        let unpacked: Vec<(&str, &[u8])> =
            opened.inline.iter().map(|(s, _, data)| (s.as_str(), data.as_slice())).collect();
        assert_eq!(unpacked, vec![("cid:logo@x", &b"hello"[..]), ("cid:small@x", &b"small"[..])]);
    }

    /// Jeroen, Dec 2026: an order mail showed "1", "Tacos (L)" and "€9.99" on three lines.
    #[test]
    fn the_cells_of_an_order_row_are_on_one_line() {
        let raw = format!("Content-Type: text/html; charset=utf-8\r\n\r\n{ORDER_MAIL}\r\n");
        let b = parse_body(raw.as_bytes());
        let text: Vec<&str> = b.text.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(
            text,
            vec![
                "Your order's been received",
                "Great news! The Soup Corner has received your order. Do you have questions or comments about your order? Please call the shop.",
                "1   Soup of the day   €4.50",
                // Twice in the mail (two times the same extra), so twice on screen.
                "Extra bread",
                "Extra bread",
                "2   Cheese toast   €7.00",
                "No sauce",
                "Subtotal:   €11.50",
                "Delivery:   €3.00",
                "Total:   €14.50",
            ]
        );
        // Bold survives the join: the name of the dish, not the amount or the price.
        let row = b.lines.iter().find(|l| l.text().starts_with("1 ")).unwrap();
        let bold: Vec<&str> = row.spans.iter().filter(|s| s.bold).map(|s| s.text.as_str()).collect();
        assert_eq!(bold, vec!["Soup of the day"]);
        assert!(b.lines[0].heading, "the heading above the table is still a heading");
    }

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap()
    }

    fn images(b: &MessageBody) -> Vec<&rustle_domain::BodyImage> {
        b.lines.iter().filter_map(|l| l.image.as_ref()).collect()
    }

    /// Test report: newsletters showed ASCII tables, Markdown, footnotes and hidden preheaders.
    #[test]
    fn newsletter_is_clean_text_with_links_and_pictures() {
        let b = parse_body(&fixture("newsletter.eml"));
        let junk = ['─', '│', '┼', '┌', '═'];
        assert!(!b.text.contains(junk), "{}", b.text);
        for marker in ["**", "##", "[1]", "Preheader", "\u{034F}"] {
            assert!(!b.text.contains(marker), "{marker} in {}", b.text);
        }
        assert!(b.text.contains("Hi there, your picks are ready"));
        assert!(b.text.contains("€ 12,99"), "{}", b.text);
        assert!(b.text.contains("• Free returns"), "{}", b.text);
        assert!(b.lines.iter().any(|l| l.heading && l.text() == "Hi there, your picks are ready"));
        assert!(b.lines.iter().any(|l| l.spans.iter().any(|s| s.bold && s.text == "Wireless mouse")));
        let mail = b.lines.iter().flat_map(|l| &l.spans).find(|s| s.text == "help@shop.example").unwrap();
        assert_eq!(mail.link.as_deref(), Some("mailto:help@shop.example"));
        assert!(b.lines.iter().all(|l| l.text().chars().count() < 200), "no pre-wrapping needed");
        assert!(!b.lines.windows(2).any(|w| w[0].is_blank() && w[1].is_blank()), "blank runs squeezed");

        let pics = images(&b);
        let srcs: Vec<&str> = pics.iter().map(|i| i.src.as_str()).collect();
        assert_eq!(
            srcs,
            vec![
                "https://img.shop.example/logo.png",
                "https://img.shop.example/p1.jpg",
                "https://img.shop.example/p2.jpg"
            ],
            "tracking pixels and hidden pictures are left out"
        );
        assert_eq!(pics[0].alt, "Shop Example");
        assert_eq!(pics[0].link.as_deref(), Some("https://shop.example/home"));
        assert_eq!(pics[1].alt, "");
    }

    /// Test report: the text part had raw tags and tracking links; the HTML part is what webmail shows.
    #[test]
    fn junk_text_part_is_ignored_when_there_is_html() {
        let b = parse_body(&fixture("both_parts.eml"));
        assert_eq!(b.text, "Read the news about graphics.");
        assert!(b.lines[0].spans.iter().any(|s| s.italic && s.text == "graphics"));
    }

    /// Test report: logos showed as attachment-1..11 chips without a file extension.
    #[test]
    fn inline_pictures_are_shown_not_listed() {
        let raw = fixture("inline_images.eml");
        let b = parse_body(&raw);
        let srcs: Vec<&str> = images(&b).iter().map(|i| i.src.as_str()).collect();
        assert_eq!(srcs, vec!["cid:logo@parcel", "cid:banner@parcel"]);
        let names: Vec<&str> = b.attachments.iter().map(|a| a.filename.as_str()).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert_eq!(names[0], "label.pdf");
        assert!(names[1].starts_with("attachment-") && names[1].ends_with(".jpg"), "{names:?}");
        for a in &b.attachments {
            assert!(attachment_bytes(&raw, a.index).is_some());
        }
        assert_eq!(attachment_bytes(&raw, b.attachments[0].index).unwrap(), b"%PDF-1.4\nfake");
        let (mime, bytes) = inline_image(&raw, "cid:logo@parcel").unwrap();
        assert_eq!(mime, "image/gif");
        assert!(bytes.starts_with(b"GIF89a"));
        assert!(inline_image(&raw, "cid:<BANNER@parcel>").is_some());
        assert!(inline_image(&raw, "cid:nope").is_none());
        let fwd: Vec<String> = all_attachments(&raw).into_iter().map(|a| a.filename).collect();
        assert_eq!(fwd.len(), 2);
    }

    /// Review finding: opening a mail unpacked it again for every picture.
    #[test]
    fn open_mail_gives_the_text_and_its_pictures_in_one_pass() {
        let raw = fixture("inline_images.eml");
        let opened = open_mail(&raw, 1_000_000);
        assert_eq!(opened.body, parse_body(&raw));
        let inline: Vec<(&str, &str)> =
            opened.inline.iter().map(|(src, mime, _)| (src.as_str(), mime.as_str())).collect();
        assert_eq!(inline, vec![("cid:logo@parcel", "image/gif"), ("cid:banner@parcel", "image/png")]);
        assert_eq!(opened.inline[0].2, inline_image(&raw, "cid:logo@parcel").unwrap().1);
        // Of the two attachments only the picture gets a preview, not the PDF.
        let jpg = &opened.body.attachments[1];
        assert_eq!(opened.attached.len(), 1);
        assert_eq!((opened.attached[0].0, opened.attached[0].1.as_str()), (jpg.index, "image/jpeg"));
        assert_eq!(opened.attached[0].2, attachment_bytes(&raw, jpg.index).unwrap());

        // Over the limit: no preview bytes are copied.
        assert!(open_mail(&raw, 3).attached.is_empty());
        // Unreadable input still gives text, and no pictures.
        let junk = open_mail(&[0xff, 0x00, 0x13], 1_000_000);
        assert!(junk.inline.is_empty() && junk.attached.is_empty());
        assert_eq!(junk.body, parse_body(&[0xff, 0x00, 0x13]));
    }

    /// Test report: quotes were plain ">" lines and replies ended in rows of empty ">".
    #[test]
    fn quotes_get_depth_and_links_are_clickable() {
        let b = parse_body(&fixture("reply_chain.eml"));
        let first = &b.lines[0];
        let links: Vec<(&str, &str)> =
            first.spans.iter().filter_map(|s| Some((s.text.as_str(), s.link.as_deref()?))).collect();
        assert_eq!(
            links,
            vec![
                ("www.example.com/help", "https://www.example.com/help"),
                ("https://example.com/faq", "https://example.com/faq")
            ]
        );
        assert!(first.text().ends_with("faq."), "trailing dot stays text");
        let quoted: Vec<(u8, String)> = b.lines.iter().filter(|l| l.quote > 0).map(|l| (l.quote, l.text())).collect();
        assert_eq!(
            quoted,
            vec![(1, "We sent a new pair.".into()), (1, "".into()), (2, "Mine are broken.".into())],
            "{:#?}",
            b.lines
        );
        assert!(b.text.ends_with(">> Mine are broken."), "{}", b.text);
    }

    #[test]
    fn invisible_characters_and_rules_are_removed() {
        let raw = "Content-Type: text/plain; charset=utf-8\r\n\r\nHi\u{034F}\u{200B} there\r\n------------\r\n\u{034F}\u{034F}\r\n\r\nBye\r\n";
        let b = parse_body(raw.as_bytes());
        assert_eq!(b.text, "Hi there\n\nBye");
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

    #[test]
    fn cid_canonicalization_non_image_rejection_and_message_id_sanitization() {
        // Percent-encoded, uppercase CID: matches Content-ID, while non-image cid part is rejected.
        let raw = b"MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"b\"\r\n\r\n\
            --b\r\nContent-Type: text/html\r\n\r\n<img src=\"CID:logo%40shop.be\">\r\n\
            --b\r\nContent-Type: image/png\r\nContent-ID: <logo@shop.be>\r\nContent-Transfer-Encoding: base64\r\n\r\n\
            iVBORw0KGgo=\r\n\
            --b\r\nContent-Type: application/pdf\r\nContent-ID: <doc@shop.be>\r\nContent-Transfer-Encoding: base64\r\n\r\n\
            JVBERi0xLjQK\r\n--b--\r\n";
        assert!(inline_image(raw, "CID:logo%40shop.be").is_some());
        assert!(inline_image(raw, "cid:logo@shop.be").is_some());
        assert!(inline_image(raw, "cid:doc@shop.be").is_none(), "non-image cid must not be returned as image");

        // Control chars and invalid angle brackets are stripped from Message-ID / References.
        let dirty = b"Message-ID: <bad id\x07@x.be>\r\nReferences: <ok@x.be> <two\x1b@x.be>\r\n\r\n";
        let info = thread_info(dirty);
        assert!(info.message_id.is_none(), "whitespace/control char Message-ID dropped: {:?}", info.message_id);
        assert_eq!(info.references, vec!["<ok@x.be>"]);
    }
}

#[cfg(test)]
mod speed_tests {
    use super::*;

    /// Big newsletters must still open quickly (the converter is told not to wrap).
    #[test]
    fn big_html_mail_converts_fast() {
        let mut html = String::from("<html><body><table>");
        for i in 0..3000 {
            html.push_str(&format!(
                "<tr><td><a href=\"https://x.be/{i}\"><img src=\"https://img.x.be/{i}.png\" alt=\"item {i}\"></a></td><td><b>Product {i}</b> costs <i>{i},99</i></td></tr>"
            ));
        }
        html.push_str("</table></body></html>");
        let raw = format!("Content-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n");
        let start = std::time::Instant::now();
        let b = parse_body(raw.as_bytes());
        let took = start.elapsed();
        assert!(b.lines.iter().filter(|l| l.image.is_some()).count() == 3000);
        assert!(took < std::time::Duration::from_secs(3), "took {took:?} for {} bytes", raw.len());
    }

    #[test]
    fn mime_type_comes_from_the_file_extension() {
        assert_eq!(mime_for_name("Factuur.PDF"), "application/pdf");
        assert_eq!(mime_for_name("photo.jpeg"), "image/jpeg");
        assert_eq!(mime_for_name("part.3mf"), "model/3mf");
        assert_eq!(mime_for_name("README"), "application/octet-stream");
        assert_eq!(mime_for_name("archive.tar.weird"), "application/octet-stream");
    }
}
