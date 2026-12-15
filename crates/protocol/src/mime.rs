//! Turning a raw message into something readable: styled paragraphs, plain
//! text for quoting and search, and a list of real attachments.

use html2text::render::RichAnnotation;
use std::collections::HashSet;

use html2text::config::ImageRenderMode;
use mail_parser::{Message, MessageParser, MessagePart, PartKind};
use rustle_domain::{AttachmentInfo, BodyImage, BodyLine, MessageBody, OutgoingAttachment, Span};

/// Wide enough that html2text never wraps: the reading pane wraps to its own width.
const NO_WRAP: usize = 4000;

/// Parse a full message. Never fails: unreadable input gives the raw bytes as text.
pub fn parse_body(raw: &[u8]) -> MessageBody {
    match MessageParser::default().parse(raw) {
        Some(msg) => body_of(&msg),
        None => unreadable(raw),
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
}

/// A mail's own HTML, made safe (see [`crate::original::safe_page`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OriginalPage {
    pub html: String,
    /// The pictures the page asks for, as the mail names them (`cid:…`, `https://…`).
    pub pictures: Vec<String>,
}

/// Everything the reading pane needs from a message, with one pass over it.
/// Attached pictures over `preview_limit` bytes are left out.
pub fn open_mail(raw: &[u8], preview_limit: usize) -> OpenedMail {
    let Some(msg) = MessageParser::default().parse(raw) else {
        return OpenedMail { body: unreadable(raw), ..OpenedMail::default() };
    };
    let body = body_of(&msg);
    let mut inline: Vec<(String, String, Vec<u8>)> = Vec::new();
    for src in body.lines.iter().filter_map(|l| l.image.as_ref()).map(|i| &i.src) {
        if !src.starts_with("cid:") || inline.iter().any(|(s, ..)| s == src) {
            continue;
        }
        if let Some((mime, data)) = inline_image_in(&msg, src) {
            inline.push((src.clone(), mime, data));
        }
    }
    let attached = body
        .attachments
        .iter()
        .filter(|a| a.mime.starts_with("image/") && a.size <= preview_limit)
        .filter_map(|a| Some((a.index, a.mime.clone(), msg.attachments().nth(a.index)?.decoded().into_owned())))
        .collect();
    let original = html_part(&msg).map(|html| {
        let (html, pictures) = crate::original::safe_page(&html);
        OriginalPage { html, pictures }
    });
    // The page can show pictures of the mail that the text view leaves out.
    for src in original.iter().flat_map(|page| &page.pictures) {
        if src.starts_with("cid:")
            && !inline.iter().any(|(s, ..)| s == src)
            && let Some((mime, data)) = inline_image_in(&msg, src)
        {
            inline.push((src.clone(), mime, data));
        }
    }
    OpenedMail { body, inline, attached, original }
}

/// The text of the mail's HTML part, if it has one.
fn html_part(msg: &Message<'_>) -> Option<String> {
    let part = msg.html_body().find(|p| matches!(p.kind(), PartKind::Html)).or_else(|| {
        // A mail that is HTML only, sent as its one text part.
        msg.text_body().next().filter(|p| matches!(p.kind(), PartKind::Html))
    })?;
    Some(part.text().unwrap_or_default().into_owned())
}

fn unreadable(raw: &[u8]) -> MessageBody {
    from_lines(plain_lines(&String::from_utf8_lossy(raw)), false, Vec::new())
}

fn body_of(msg: &Message<'_>) -> MessageBody {
    // Prefer the HTML part: senders often put junk in the text part (raw tags,
    // tracking links, the message twice), and the HTML is what webmail shows.
    let (lines, from_html) = match html_part(msg) {
        Some(html) => (html_lines(&html), true),
        None => match msg.text_body().next() {
            Some(part) if matches!(part.kind(), PartKind::Text) => {
                (plain_lines(&part.text().unwrap_or_default()), false)
            }
            _ => (Vec::new(), false),
        },
    };
    let mut body = from_lines(lines, from_html, attachment_list(msg));
    body.invite = invite_in(msg);
    body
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
        let text = match part.text() {
            Some(text) => text.into_owned(),
            None => String::from_utf8_lossy(&part.decoded()).into_owned(),
        };
        text.lines().any(|l| l.trim_end().to_ascii_uppercase().starts_with("METHOD:")).then_some(text)
    })
}

fn from_lines(lines: Vec<BodyLine>, from_html: bool, attachments: Vec<AttachmentInfo>) -> MessageBody {
    let lines = tidy(lines);
    let text = lines
        .iter()
        .map(|l| match l.quote {
            0 => l.text(),
            q => format!("{} {}", ">".repeat(q as usize), l.text()).trim_end().to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    MessageBody { text, lines, from_html, attachments, invite: None }
}

/// Parts shown as attachment chips, with their position in `msg.attachments()`.
/// Images placed inside the HTML (logos, banners) are left out.
fn real_attachments<'a>(msg: &'a Message<'a>) -> impl Iterator<Item = (usize, MessagePart<'a>)> + use<'a> {
    msg.attachments().enumerate().filter(|(_, p)| !is_inline_image(p))
}

fn is_inline_image(part: &MessagePart<'_>) -> bool {
    let is_image = part.content_type().is_some_and(|ct| ct.ctype().eq_ignore_ascii_case("image"));
    let disposition = part.content_disposition().map(|d| d.ctype().to_ascii_lowercase());
    let explicit_attachment = disposition.as_deref() == Some("attachment") && part.attachment_name().is_some();
    is_image && !explicit_attachment && (part.content_id().is_some() || disposition.as_deref() == Some("inline"))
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
            let filename = match part.attachment_name().map(str::trim).filter(|n| !n.is_empty()) {
                Some(n) => n.to_string(),
                None => format!("attachment-{}.{}", index + 1, extension_for(&mime)),
            };
            AttachmentInfo { index, filename, mime, size: part.decoded_len() }
        })
        .collect()
}

/// Characters some senders use to pad or hide text; they draw as nothing or as gaps.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{034F}' | '\u{00AD}' | '\u{200B}'..='\u{200F}' | '\u{2028}' | '\u{2029}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}' | '\u{180E}'
    )
}

fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !is_invisible(*c))
        .map(|c| if c == '\u{00A0}' || c == '\u{2007}' || c == '\t' { ' ' } else { c })
        .collect()
}

/// Lines that are only drawing: rules, borders, rows of dashes.
fn is_decoration(text: &str) -> bool {
    let t = text.trim();
    t.chars().count() >= 3 && t.chars().all(|c| matches!(c, '─'..='╿' | '-' | '_' | '=' | '*' | '~' | '|' | '+' | ' '))
}

/// Stands in for a picture without alt text, so it still reaches us.
const NO_ALT: &str = "\u{FFFC}";

fn html_lines(html: &str) -> Vec<BodyLine> {
    let hidden = invisible_images(html);
    // "1 | Soup | €4.50" in three table cells reads as one line, not three.
    let joined = crate::rows::join_short_rows(html);
    let html = match &joined {
        Some((with_rows, rows)) => {
            tracing::debug!(rows, "short table rows put on one line");
            with_rows.as_str()
        }
        None => html,
    };
    let lines = html2text::config::rich()
        .use_doc_css()
        .empty_img_mode(ImageRenderMode::Replace(NO_ALT))
        .raw_mode(true)
        .no_link_wrapping()
        .link_footnotes(false)
        .lines_from_read(html.as_bytes(), NO_WRAP);
    let lines = match lines {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!(error = %e, "could not convert HTML, showing it as text");
            return plain_lines(html);
        }
    };
    let mut out = Vec::new();
    for line in &lines {
        let mut spans: Vec<Span> = Vec::new();
        let mut quote_of_line = None;
        for ts in line.tagged_strings() {
            let link = ts.tag.iter().find_map(|a| match a {
                RichAnnotation::Link(u) => Some(u.clone()).filter(|u| is_web_link(u)),
                _ => None,
            });
            let image = ts.tag.iter().find_map(|a| match a {
                RichAnnotation::Image(src) => Some(src.trim().to_string()),
                _ => None,
            });
            if let Some(src) = image {
                // A picture ends the text before it and gets a line of its own.
                if !spans.is_empty() {
                    let l = strip_prefixes(std::mem::take(&mut spans));
                    quote_of_line.get_or_insert(l.quote);
                    out.push(l);
                }
                if is_shown_image(&src) && !hidden.contains(&src) {
                    let alt = clean(&ts.s).replace(NO_ALT, "").trim().to_string();
                    out.push(BodyLine {
                        quote: quote_of_line.unwrap_or(0),
                        image: Some(BodyImage { src, alt, link }),
                        ..Default::default()
                    });
                }
                continue;
            }
            let text = clean(&ts.s).replace(NO_ALT, "");
            if text.is_empty() {
                continue;
            }
            push_span(
                &mut spans,
                Span {
                    text,
                    bold: ts.tag.iter().any(|a| matches!(a, RichAnnotation::Strong)),
                    italic: ts.tag.iter().any(|a| matches!(a, RichAnnotation::Emphasis)),
                    link,
                },
            );
        }
        if !spans.is_empty() || quote_of_line.is_none() {
            out.push(strip_prefixes(spans));
        }
    }
    out
}

fn is_shown_image(src: &str) -> bool {
    let s = src.to_ascii_lowercase();
    s.starts_with("cid:") || s.starts_with("https://") || s.starts_with("http://")
}

/// Pictures that are not meant to be seen: tracking pixels (1x1) and hidden images.
fn invisible_images(html: &str) -> HashSet<String> {
    let mut found = HashSet::new();
    let lower = html.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find("<img") {
        let start = from + i;
        let end = lower[start..].find('>').map(|e| start + e).unwrap_or(lower.len());
        let tag = &lower[start..end];
        let tiny = |name: &str| {
            attr(tag, name).and_then(|v| v.trim_end_matches("px").trim().parse::<f32>().ok()).is_some_and(|n| n <= 3.0)
        };
        let style = attr(tag, "style").unwrap_or_default().replace(' ', "");
        let hidden = style.contains("display:none")
            || style.contains("visibility:hidden")
            || style.contains("width:1px")
            || style.contains("height:1px")
            || style.contains("width:0")
            || style.contains("height:0");
        if tiny("width") || tiny("height") || hidden {
            // Keep the original case of the address.
            if let Some(src) = attr(&html[start..end], "src").or_else(|| attr(&html[start..end], "SRC")) {
                found.insert(src.trim().to_string());
            }
        }
        from = end.max(start + 4);
    }
    found
}

/// The value of `name="..."` (or '...' or bare) inside one tag.
fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        let before_ok = at == 0 || lower[..at].ends_with(|c: char| c.is_whitespace());
        let rest = lower[at + name.len()..].trim_start();
        if before_ok && rest.starts_with('=') {
            let offset = tag.len() - rest.len() + 1;
            let value = tag[offset..].trim_start();
            return Some(match value.chars().next() {
                Some(q @ ('"' | '\'')) => value[1..].split(q).next().unwrap_or("").to_string(),
                _ => value.split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or("").to_string(),
            });
        }
        from = at + name.len();
    }
    None
}

/// The picture sent with the message under `Content-ID: <cid>`, as (mime type, bytes).
pub fn inline_image(raw: &[u8], cid: &str) -> Option<(String, Vec<u8>)> {
    inline_image_in(&MessageParser::default().parse(raw)?, cid)
}

fn inline_image_in(msg: &Message<'_>, cid: &str) -> Option<(String, Vec<u8>)> {
    let want = cid.trim_start_matches("cid:").trim_matches(|c| c == '<' || c == '>');
    let parts = msg.html_body().chain(msg.attachments());
    for part in parts {
        let id = part.content_id().map(|c| c.trim_matches(|c| c == '<' || c == '>').to_string());
        if id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(want)) {
            return Some((mime_of(&part), part.decoded().into_owned()));
        }
    }
    None
}

fn is_web_link(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    u.starts_with("http://") || u.starts_with("https://") || u.starts_with("mailto:")
}

/// Join with the previous span when the style is the same.
fn push_span(spans: &mut Vec<Span>, span: Span) {
    if let Some(last) = spans.last_mut()
        && last.bold == span.bold
        && last.italic == span.italic
        && last.link == span.link
    {
        last.text.push_str(&span.text);
        return;
    }
    spans.push(span);
}

/// html2text marks quotes, headings and bullets with text prefixes; turn them into line properties.
fn strip_prefixes(mut spans: Vec<Span>) -> BodyLine {
    let mut line = BodyLine::default();
    if let Some(first) = spans.first_mut() {
        let mut t = first.text.as_str();
        while let Some(rest) = t.strip_prefix("> ") {
            line.quote += 1;
            t = rest;
        }
        let hashes = t.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
            line.heading = true;
            t = &t[hashes + 1..];
        }
        let t = match t.strip_prefix("* ") {
            Some(rest) => format!("• {rest}"),
            None => t.to_string(),
        };
        first.text = t;
    }
    spans.retain(|s| !s.text.is_empty());
    line.spans = spans;
    line
}

/// Plain text: quote depth from leading ">", and web addresses made clickable.
fn plain_lines(text: &str) -> Vec<BodyLine> {
    text.replace("\r\n", "\n")
        .lines()
        .map(|raw| {
            let mut rest = raw;
            let mut quote = 0u8;
            loop {
                let t = rest.trim_start_matches(' ');
                match t.strip_prefix('>') {
                    Some(r) => {
                        quote = quote.saturating_add(1);
                        rest = r;
                    }
                    None => break,
                }
            }
            let rest = if quote > 0 { rest.strip_prefix(' ').unwrap_or(rest) } else { rest };
            BodyLine { spans: linkify(&clean(rest)), quote, ..Default::default() }
        })
        .collect()
}

fn linkify(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let lower = rest.to_ascii_lowercase();
        let found = ["https://", "http://", "www."]
            .iter()
            .filter_map(|p| lower.find(p))
            .filter(|&i| i == 0 || !rest[..i].ends_with(|c: char| c.is_alphanumeric()))
            .min();
        let Some(start) = found else {
            plain.push_str(rest);
            break;
        };
        plain.push_str(&rest[..start]);
        let tail = &rest[start..];
        let mut end = tail.find(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == '"').unwrap_or(tail.len());
        while end > 0 && tail[..end].ends_with(['.', ',', ')', ';', ':', '!', '?', ']']) {
            end -= 1;
        }
        let url = &tail[..end];
        if url.len() <= 4 {
            plain.push_str(&tail[..end.max(1)]);
            rest = &tail[end.max(1)..];
            continue;
        }
        if !plain.is_empty() {
            spans.push(Span { text: std::mem::take(&mut plain), ..Default::default() });
        }
        let target =
            if url.to_ascii_lowercase().starts_with("www.") { format!("https://{url}") } else { url.to_string() };
        spans.push(Span { text: url.to_string(), link: Some(target), ..Default::default() });
        rest = &tail[end..];
    }
    if !plain.is_empty() {
        spans.push(Span { text: plain, ..Default::default() });
    }
    spans
}

/// Trim line ends, drop drawing-only lines, squeeze blank runs (also inside quotes)
/// and remove blank lines at the start and end.
fn tidy(lines: Vec<BodyLine>) -> Vec<BodyLine> {
    let mut out: Vec<BodyLine> = Vec::with_capacity(lines.len());
    for mut line in lines {
        if let Some(last) = line.spans.last_mut() {
            let trimmed = last.text.trim_end().len();
            last.text.truncate(trimmed);
        }
        line.spans.retain(|s| !s.text.is_empty());
        if is_decoration(&line.text()) {
            line.spans.clear();
        }
        if line.is_blank() {
            line.spans.clear();
            if out.last().is_none_or(|l| l.is_blank()) {
                continue;
            }
        }
        out.push(line);
    }
    while out.last().is_some_and(|l| l.is_blank()) {
        out.pop();
    }
    out
}

/// The decoded bytes of attachment number `index`.
pub fn attachment_bytes(raw: &[u8], index: usize) -> Option<Vec<u8>> {
    let msg = MessageParser::default().parse(raw)?;
    msg.attachments().nth(index).map(|p| p.decoded().into_owned())
}

/// The real attachments with their bytes, for forwarding. Inline images are left out.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mail_file_reads_as_text() {
        let text = eml_as_text(MULTI);
        assert!(text.starts_with("From: a@b.c\nSubject: pics\nAttachments: dragon.jpg\n\n"), "{text}");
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
    fn prefers_html_over_plain_and_lists_attachments() {
        let b = parse_body(MULTI);
        assert_eq!(b.text, "HTML version");
        assert!(b.from_html);
        assert!(b.lines[0].spans.iter().any(|s| s.bold && s.text == "version"));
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

    fn images(b: &MessageBody) -> Vec<&BodyImage> {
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
