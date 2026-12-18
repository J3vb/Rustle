//! A mail's own HTML, made safe to show in a web view ("original look").
//!
//! The page that comes out can do nothing by itself: no scripts, no frames, no page of
//! its own choosing, and it loads nothing from the internet. Every picture address is
//! turned into an address inside the app (`/pic?src=…`), so the web view asks Rustle for
//! it and Rustle decides, with the same rules as the clean view, whether that picture
//! was downloaded. The web view adds a second lock with [`CONTENT_SECURITY_POLICY`].

use html5ever::serialize::{SerializeOpts, serialize};
use html5ever::tendril::TendrilSink;
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{ParseOpts, parse_document};
use markup5ever_rcdom::{NodeData, RcDom, SerializableHandle};

/// Sent with the page. Even if something slipped through the cleaning: no scripts, no
/// frames, no forms that send, and pictures only from the app itself or from inside the page.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'; \
     font-src data:; script-src 'none'; frame-src 'none'; object-src 'none'; media-src 'none'; \
     form-action 'none'; base-uri 'none'";

/// Where the web view asks for the pictures of the mail.
pub const PICTURE_PATH: &str = "/pic";

/// Comes first in the page, so the mail's own styles win over it.
const STYLE: &str = "<style>html{background:#fff;color:#1b1d22}\
body{margin:14px;font-family:\"Segoe UI\",Arial,Helvetica,sans-serif;font-size:14px;line-height:1.45;\
overflow-wrap:anywhere}</style>";

/// The first lines of every page: the charset, the policy once more inside the page
/// itself (in case a web view does not read it from the answer), no looking up of the
/// names in links, and our base style.
fn base() -> String {
    format!(
        "<meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{CONTENT_SECURITY_POLICY}\">\
         <meta http-equiv=\"x-dns-prefetch-control\" content=\"off\">{STYLE}"
    )
}

/// Elements that are taken out with everything in them.
fn is_banned(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "iframe"
            | "frame"
            | "frameset"
            | "object"
            | "embed"
            | "applet"
            | "link"
            | "base"
            | "meta"
            | "portal"
    )
}

/// The page to show for this HTML, and the pictures it asks for (`http(s)` and `cid:`
/// addresses as they stand in the mail, each once, in the order of the page).
pub fn safe_page(html: &str) -> (String, Vec<String>) {
    let (page, pictures, _) = safe_page_with_links(html);
    (page, pictures)
}

/// As [`safe_page`], plus a pre-extracted map of normalized link URL -> visible texts
/// (anchor text and descendant `<img alt>` / `<area alt>`), so link hover checks are O(1).
pub fn safe_page_with_links(html: &str) -> (String, Vec<String>, std::collections::HashMap<String, Vec<String>>) {
    let Some((dom, pictures)) = cleaned(html, false) else {
        return (format!("<html><head>{}</head><body></body></html>", base()), Vec::new(), Default::default());
    };
    let links = extract_links_from_dom(&dom);
    let mut out = Vec::new();
    let document: SerializableHandle = dom.document.clone().into();
    let opts = SerializeOpts { scripting_enabled: false, ..Default::default() };
    if serialize(&mut out, &document, opts).is_err() {
        out.clear();
    }
    let mut page = String::from_utf8(out).unwrap_or_default();
    // The parser always makes a <head>. Our charset and base style go first in it.
    match page.find("<head").and_then(|at| page[at..].find('>').map(|end| at + end + 1)) {
        Some(at) => page.insert_str(at, &base()),
        None => page = format!("<html><head>{}</head><body></body></html>", base()),
    }
    (format!("<!DOCTYPE html>{page}"), pictures, links)
}

/// Pictures that are not meant to be seen (1x1 tracking pixels and hidden images),
/// extracted with the HTML5 parser so HTML entities like `&amp;` are decoded accurately.
pub(crate) fn hidden_images(html: &str) -> std::collections::HashSet<String> {
    let opts = ParseOpts {
        tree_builder: TreeBuilderOpts { scripting_enabled: false, ..Default::default() },
        ..Default::default()
    };
    let Ok(dom) = parse_document(RcDom::default(), opts).from_utf8().read_from(&mut html.as_bytes()) else {
        return std::collections::HashSet::new();
    };
    let mut found = std::collections::HashSet::new();
    let mut todo = vec![dom.document.clone()];
    while let Some(node) = todo.pop() {
        if let NodeData::Element { name, attrs, .. } = &node.data
            && &*name.local == "img"
        {
            let attrs = attrs.borrow();
            if is_not_meant_to_be_seen(&attrs)
                && let Some(src) = attrs.iter().find(|a| &*a.name.local == "src").map(|a| a.value.trim().to_string())
                && !src.is_empty()
            {
                found.insert(src);
            }
        }
        todo.extend(node.children.borrow().iter().rev().cloned());
    }
    found
}

// What `DARK_STYLE` turns back to its own colours.
macro_rules! turned_back {
    () => {
        "img,video,picture,canvas,svg image,[background],[style*=\"background-image\"],\
[style*=\"background:url\"],[style*=\"background: url\"]"
    };
}

/// Turns the whole page around (white becomes near black, dark text light) with the hue kept, and
/// pictures are turned back so photos and logos look as they should. A picture inside something that was
/// already turned back (a cell with a background, a `<picture>`) is left as it is,
/// or it would be turned twice and end up inverted.
const DARK_STYLE: &str = concat!(
    "<style id=\"rustle-dark\">html{filter:invert(1) hue-rotate(180deg)!important;background:#fff!important}",
    turned_back!(),
    "{filter:invert(1) hue-rotate(180deg)!important}:is(",
    turned_back!(),
    ") :is(",
    turned_back!(),
    "){filter:none!important}</style>"
);

/// The same safe page with dark colours, for the "Dark mail" setting. Only adds a style:
/// the page stays as safe as [`safe_page`] made it.
/// It goes right after our base style, the first thing in the page, so no text of the
/// mail can stand before it; `!important` makes it win over the mail's own styles.
pub fn darkened(page: &str) -> String {
    page.replacen(STYLE, &format!("{STYLE}{DARK_STYLE}"), 1)
}

/// Parse and clean `html`. `plain`: also without any style of the mail's own (for
/// printing, so the mail can't hide or fake the header above it), keeping picture
/// addresses that already point inside the app.
fn cleaned(html: &str, plain: bool) -> Option<(RcDom, Vec<String>)> {
    let opts = ParseOpts {
        tree_builder: TreeBuilderOpts { scripting_enabled: false, ..Default::default() },
        ..Default::default()
    };
    let dom = parse_document(RcDom::default(), opts).from_utf8().read_from(&mut html.as_bytes()).ok()?;
    let mut pictures: Vec<String> = Vec::new();
    let mut todo = vec![dom.document.clone()];
    while let Some(node) = todo.pop() {
        node.children.borrow_mut().retain(|child| match &child.data {
            NodeData::Element { name, .. } => !is_banned(&name.local) && !(plain && &*name.local == "style"),
            // Comments can hide markup for other mail programs; a doctype of the mail's
            // own choosing can switch the web view to an old layout mode.
            NodeData::Comment { .. } | NodeData::ProcessingInstruction { .. } | NodeData::Doctype { .. } => false,
            _ => true,
        });
        if let NodeData::Element { name, attrs, .. } = &node.data {
            let tag: &str = &name.local;
            let mut attrs = attrs.borrow_mut();
            attrs.retain(|a| {
                let key: String = a.name.local.to_ascii_lowercase().to_string();
                let script_link = matches!(key.as_str(), "href" | "src" | "action" | "formaction" | "xlink:href")
                    && is_script_address(&a.value);
                let svg_external_ref =
                    matches!(tag, "image" | "use" | "feimage") && matches!(key.as_str(), "href" | "xlink:href");
                !(key.starts_with("on")
                    || key == "srcset"
                    || key == "srcdoc"
                    || key == "formaction"
                    || key == "background"
                    || (tag == "form" && key == "action")
                    || key == "ping"
                    // The mail's own hover text: the web view draws it as a second box on top
                    // of ours with the link's address, and it can say anything about a link.
                    || key == "title"
                    || script_link
                    || svg_external_ref
                    || (plain && matches!(key.as_str(), "style" | "class" | "id")))
            });
            if !plain {
                for a in attrs.iter_mut() {
                    if str::eq_ignore_ascii_case(&a.name.local, "style") {
                        let cleaned_css = clean_style(&a.value);
                        if cleaned_css.as_str() != &*a.value {
                            a.value = cleaned_css.into();
                        }
                    }
                }
            }
            if tag == "style" && !plain {
                for child in node.children.borrow().iter() {
                    if let NodeData::Text { contents } = &child.data {
                        let mut text = contents.borrow_mut();
                        let cleaned_css = clean_style(&text);
                        if cleaned_css.as_str() != &**text {
                            *text = cleaned_css.into();
                        }
                    }
                }
            }
            if matches!(tag, "img" | "input" | "source" | "video" | "audio" | "track" | "image") {
                let unseen = tag == "img" && is_not_meant_to_be_seen(&attrs);
                for a in attrs.iter_mut().filter(|a| matches!(&*a.name.local, "src" | "poster")) {
                    let src = a.value.trim().to_string();
                    let lower = src.to_ascii_lowercase();
                    if tag == "img"
                        && (lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("cid:"))
                    {
                        a.value = picture_address(&src).into();
                        if !unseen && !pictures.contains(&src) {
                            pictures.push(src);
                        }
                    } else if plain && tag == "img" && src.starts_with(&format!("{PICTURE_PATH}?src=")) {
                        // Already an address inside the app (a page that was cleaned before).
                    } else if !(tag == "img" && is_safe_raster_data_image(&lower)) {
                        a.value = "".into();
                    }
                }
            }
        }
        todo.extend(node.children.borrow().iter().rev().cloned());
    }
    Some((dom, pictures))
}

fn is_safe_raster_data_image(lower: &str) -> bool {
    [
        "data:image/png",
        "data:image/jpeg",
        "data:image/jpg",
        "data:image/gif",
        "data:image/webp",
        "data:image/bmp",
        "data:image/x-icon",
        "data:image/vnd.microsoft.icon",
    ]
    .iter()
    .any(|prefix| lower.strip_prefix(prefix).is_some_and(|rest| rest.starts_with([';', ','])))
}

/// Strip CSS `/* ... */` comments and decode simple `\` escapes so obfuscated
/// `@import`, `url(...)`, and `image-set(...)` cannot evade filtering.
fn normalize_css_for_scan(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let bytes = css.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                let next = css[i + 1..].chars().next().unwrap_or(' ');
                out.push('\\');
                out.push(next);
                i += 1 + next.len_utf8();
                continue;
            }
            if b == q {
                quote = None;
            }
            let Some(ch) = css[i..].chars().next() else { break };
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
            continue;
        }
        if b == b'\\' && i + 1 < bytes.len() {
            let (ch, next_i) = decode_css_escape(css, i);
            if let Some(ch) = ch
                && !matches!(ch, '"' | '\'' | '\\' | '(' | ')')
            {
                out.push(ch);
                i = next_i;
                continue;
            }
        }
        let Some(ch) = css[i..].chars().next() else { break };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn decode_css_escape(css: &str, backslash_pos: usize) -> (Option<char>, usize) {
    let bytes = css.as_bytes();
    let Some(&next) = bytes.get(backslash_pos + 1) else { return (None, bytes.len()) };
    if next.is_ascii_hexdigit() {
        let mut hex_end = backslash_pos + 1;
        while hex_end < bytes.len() && hex_end < backslash_pos + 7 && bytes[hex_end].is_ascii_hexdigit() {
            hex_end += 1;
        }
        let mut after = hex_end;
        if bytes.get(after).is_some_and(u8::is_ascii_whitespace) {
            after += 1;
        }
        let ch = u32::from_str_radix(&css[backslash_pos + 1..hex_end], 16)
            .ok()
            .and_then(char::from_u32)
            .filter(|c| !c.is_control());
        return (ch, after);
    }
    if next == b'\n' || next == b'\r' {
        return (None, backslash_pos + 1);
    }
    let ch = css[backslash_pos + 1..].chars().next();
    let len = ch.map_or(0, char::len_utf8);
    (ch.filter(|c| !c.is_control()), backslash_pos + 1 + len)
}

fn unescape_css_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let (ch, next_i) = decode_css_escape(s, i);
            if let Some(ch) = ch {
                out.push(ch);
            }
            i = next_i;
            continue;
        }
        let Some(ch) = s[i..].chars().next() else { break };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn clean_style(css: &str) -> String {
    let css = normalize_css_for_scan(css);
    let lower = css.to_ascii_lowercase();
    let mut out = String::with_capacity(css.len());
    let mut i = 0;
    while i < css.len() {
        if lower[i..].starts_with("@import") {
            let end = lower[i..].find([';', '\n']).map_or(css.len(), |n| i + n + 1);
            out.push_str("/* blocked */");
            i = end;
            continue;
        }
        if lower[i..].starts_with("image-set(") || lower[i..].starts_with("-webkit-image-set(") {
            let fn_len = if lower[i..].starts_with("image-set(") { 10 } else { 18 };
            let rest = i + fn_len;
            out.push_str("none");
            i = find_css_paren(&css[rest..]).map_or(css.len(), |close| rest + close + 1);
            continue;
        }
        if lower[i..].starts_with("url(") {
            let rest = i + 4;
            let close = find_css_paren(&css[rest..]);
            let inner = match close {
                Some(end) => css[rest..rest + end].trim(),
                None => css[rest..].trim(),
            };
            let unquoted = inner
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                .unwrap_or(inner);
            let target = unescape_css_value(unquoted);
            let target = target.trim();
            let safe = target.starts_with('#') || is_safe_raster_data_image(target);
            if !safe {
                out.push_str("none");
                i = close.map_or(css.len(), |end| rest + end + 1);
                continue;
            }
        }
        let Some(ch) = css[i..].chars().next() else { break };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn find_css_paren(s: &str) -> Option<usize> {
    let mut quote = None;
    let mut depth = 0usize;
    for (idx, b) in s.bytes().enumerate() {
        match (quote, b) {
            (None, b'\'' | b'"') => quote = Some(b),
            (Some(q), b) if b == q => quote = None,
            (None, b'(') => depth += 1,
            (None, b')') if depth > 0 => depth -= 1,
            (None, b')') => return Some(idx),
            _ => {}
        }
    }
    None
}

/// What is inside the `<body>` of a cleaned document, as HTML.
fn body_html(dom: &RcDom) -> String {
    let element = |node: &markup5ever_rcdom::Handle, tag: &str| matches!(&node.data, NodeData::Element { name, .. } if &*name.local == tag);
    let html = dom.document.children.borrow().iter().find(|n| element(n, "html")).cloned();
    let body = html.and_then(|h| h.children.borrow().iter().find(|n| element(n, "body")).cloned());
    let mut out = Vec::new();
    for child in body.map(|b| b.children.borrow().clone()).unwrap_or_default() {
        let handle: SerializableHandle = child.into();
        let opts = SerializeOpts {
            scripting_enabled: false,
            traversal_scope: html5ever::serialize::TraversalScope::IncludeNode,
            ..Default::default()
        };
        if serialize(&mut out, &handle, opts).is_err() {
            return String::new();
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

/// A tracking pixel or a hidden picture: at most 3 pixels wide or high, or hidden by its
/// own style. Its place in the page stays, but it is never downloaded (as in the clean view).
fn is_not_meant_to_be_seen(attrs: &[html5ever::Attribute]) -> bool {
    let value = |name: &str| attrs.iter().find(|a| &*a.name.local == name).map(|a| a.value.to_ascii_lowercase());
    let tiny = |name: &str| {
        value(name).and_then(|v| v.trim().trim_end_matches("px").trim().parse::<f32>().ok()).is_some_and(|n| n <= 3.)
    };
    let style: String = value("style").unwrap_or_default().chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let tiny_in_style = |name: &str| {
        style.split(';').filter_map(|rule| rule.strip_prefix(name)).any(|v| {
            v.strip_prefix(':')
                .map(|v| v.trim_end_matches("!important").trim_end_matches("px"))
                .and_then(|v| v.parse::<f32>().ok())
                .is_some_and(|n| n <= 3.)
        })
    };
    tiny("width")
        || tiny("height")
        || tiny_in_style("width")
        || tiny_in_style("height")
        || style.contains("display:none")
        || style.contains("visibility:hidden")
}

fn is_script_address(value: &str) -> bool {
    let v: String =
        value.chars().filter(|c| !c.is_whitespace() && !c.is_control()).collect::<String>().to_ascii_lowercase();
    v.starts_with("javascript:") || v.starts_with("vbscript:") || v.starts_with("data:text/html")
}

/// The address inside the web view that stands for the picture `src` of the mail.
pub fn picture_address(src: &str) -> String {
    let mut out = format!("{PICTURE_PATH}?src=");
    for b in src.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Which picture of the mail a request of the web view is for, from the request's path
/// and query (`/pic?src=…`). `None` for anything else.
pub fn picture_asked(path_and_query: &str) -> Option<String> {
    let (path, query) = path_and_query.split_once('?')?;
    if path != PICTURE_PATH {
        return None;
    }
    let value = query.split('&').find_map(|pair| pair.strip_prefix("src="))?;
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex =
            (bytes[i] == b'%').then(|| value.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok().filter(|s| !s.is_empty())
}

/// A click on a link in the page: the address to hand to the browser or the mail program.
/// `None` for everything that is not a plain web or mail address.
pub fn link_to_open(url: &str) -> Option<&str> {
    let u = url.trim();
    let lower = u.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")).then_some(u)
}

/// Normalized form of a link URL so `"HTTPS://Bank.be"` and `"https://bank.be/"` match.
pub fn normalized_link_key(url: &str) -> Option<String> {
    url::Url::parse(url.trim()).ok().map(|u| u.to_string())
}

/// The texts the page shows for links to `url`, for the safe-links check. The address is
/// compared the way a browser reads it, so "HTTPS://Bank.be" in the page matches the
/// "https://bank.be/" that a click hands over.
pub fn link_texts(page: &str, url: &str) -> Vec<String> {
    let Some(wanted) = normalized_link_key(url) else { return Vec::new() };
    let opts = ParseOpts {
        tree_builder: TreeBuilderOpts { scripting_enabled: false, ..Default::default() },
        ..Default::default()
    };
    let Ok(dom) = parse_document(RcDom::default(), opts).from_utf8().read_from(&mut page.as_bytes()) else {
        return Vec::new();
    };
    extract_links_from_dom(&dom).remove(&wanted).unwrap_or_default()
}

/// Maximum nodes and bytes inspected per anchor so hostile deep trees cannot stack-overflow or stall.
const MAX_LINK_TEXT_NODES: usize = 20_000;
const MAX_LINK_TEXT_BYTES: usize = 64 * 1024;

fn extract_links_from_dom(dom: &RcDom) -> std::collections::HashMap<String, Vec<String>> {
    let mut found: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    let mut todo = vec![dom.document.clone()];
    while let Some(node) = todo.pop() {
        if let NodeData::Element { name, attrs, .. } = &node.data
            && matches!(&*name.local, "a" | "area")
        {
            let (href, alt) = {
                let attrs = attrs.borrow();
                let href = attrs.iter().find(|a| &*a.name.local == "href").map(|a| a.value.trim().to_string());
                let alt = attrs.iter().find(|a| &*a.name.local == "alt").map(|a| a.value.to_string());
                (href, alt)
            };
            if let Some(key) = href.and_then(|h| normalized_link_key(&h)) {
                let mut raw_text = String::new();
                if &*name.local == "area" {
                    if let Some(alt) = alt {
                        raw_text.push_str(&alt);
                    }
                } else {
                    text_of_iterative(&node, &mut raw_text);
                }
                let text = raw_text.split_whitespace().collect::<Vec<_>>().join(" ");
                if !text.is_empty() {
                    let list = found.entry(key).or_default();
                    if !list.contains(&text) {
                        list.push(text);
                    }
                }
            }
        }
        todo.extend(node.children.borrow().iter().rev().cloned());
    }
    found
}

fn text_of_iterative(root: &markup5ever_rcdom::Handle, out: &mut String) {
    let mut stack: Vec<markup5ever_rcdom::Handle> = root.children.borrow().iter().rev().cloned().collect();
    let mut visited = 0usize;
    while let Some(node) = stack.pop() {
        visited += 1;
        if visited > MAX_LINK_TEXT_NODES || out.len() >= MAX_LINK_TEXT_BYTES {
            break;
        }
        match &node.data {
            NodeData::Text { contents } => out.push_str(&contents.borrow()),
            NodeData::Element { name, attrs, .. } => {
                if &*name.local == "img"
                    && let Some(alt) =
                        attrs.borrow().iter().find(|a| &*a.name.local == "alt").map(|a| a.value.to_string())
                    && !alt.trim().is_empty()
                {
                    if !out.is_empty() && !out.ends_with(char::is_whitespace) {
                        out.push(' ');
                    }
                    out.push_str(&alt);
                    out.push(' ');
                }
                stack.extend(node.children.borrow().iter().rev().cloned());
            }
            _ => {}
        }
    }
}

/// Printing: only the paper look, and the header of the mail above it.
const PRINT_STYLE: &str = "<style>.rustle-print-head{font-family:\"Segoe UI\",Arial,sans-serif;font-size:13px;\
color:#1b1d22;border-bottom:1px solid #999;margin:0 0 14px;padding:0 0 8px}\
.rustle-print-head h1{font-size:18px;margin:0 0 6px}.rustle-print-head td{padding:1px 10px 1px 0;vertical-align:top}\
.rustle-print-text{white-space:pre-wrap}@media print{body{margin:0}}</style>";

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// The page to print a mail from: its subject and header lines (`label`, `value`) on top,
/// then the mail. `page` is the mail's own page from [`safe_page`] (HTML mail); without it
/// the plain `text` is printed. Every value from the mail is escaped, and the mail's own
/// styles are left out.
pub fn print_page(subject: &str, header: &[(&str, String)], page: Option<&str>, text: &str) -> String {
    let rows: String = header
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(label, value)| format!("<tr><td><b>{}</b></td><td>{}</td></tr>", escape(label), escape(value)))
        .collect();
    let head = format!("<div class=\"rustle-print-head\"><h1>{}</h1><table>{rows}</table></div>", escape(subject));
    let mail = match page {
        // Built again from the cleaned tree, without the mail's own styles: our header is
        // ours alone, and the mail can't hide it, cover it or put a false one in its place.
        Some(page) => cleaned(page, true).map(|(dom, _)| body_html(&dom)).unwrap_or_default(),
        None => format!("<div class=\"rustle-print-text\">{}</div>", escape(text)),
    };
    format!("<!DOCTYPE html><html><head>{}{PRINT_STYLE}</head><body>{head}{mail}</body></html>", base())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(page: &str) -> &str {
        let from = page.find("<body").unwrap();
        &page[from..page.find("</body>").unwrap()]
    }

    #[test]
    fn the_look_of_the_mail_is_kept() {
        let html = "<html><head><style>.big { font-size: 30px; color: #f80 }</style></head>\
                    <body bgcolor=\"#111111\"><table width=\"600\" style=\"margin:auto\"><tr>\
                    <td class=\"big\"><b>Your order</b> is <a href=\"https://example.com/track\">on its way</a></td>\
                    </tr></table></body></html>";
        let (page, pictures) = safe_page(html);
        assert!(page.starts_with(
            "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" \
             content=\"default-src 'none'; img-src 'self' data:;"
        ));
        assert!(page.contains("<style>.big { font-size: 30px; color: #f80 }</style>"), "{page}");
        assert_eq!(
            body(&page),
            "<body bgcolor=\"#111111\"><table width=\"600\" style=\"margin:auto\"><tbody><tr>\
             <td class=\"big\"><b>Your order</b> is <a href=\"https://example.com/track\">on its way</a></td>\
             </tr></tbody></table>"
        );
        assert!(pictures.is_empty());
        // Our base style stands before the mail's, so the mail's wins.
        assert!(page.find("html{background:#fff").unwrap() < page.find(".big {").unwrap());
    }

    #[test]
    fn nothing_in_the_page_can_run_or_load_by_itself() {
        let html = "<html><head><meta http-equiv=\"refresh\" content=\"0;url=https://evil.example\">\
            <meta charset=\"iso-8859-1\"><base href=\"https://evil.example/\">\
            <link rel=\"stylesheet\" href=\"https://evil.example/a.css\"><script>alert(1)</script>\
            <style>@import url('https://evil.example/c.css'); body{background:url(https://evil.example/b.png)} p{color:#222}</style></head>\
            <body onload=\"alert(2)\"><!--[if mso]><p>for another program</p><![endif]-->\
            <p onclick=\"alert(3)\" style=\"color:red\">Hello</p>\
            <a href=\" JavaScript:alert(4)\" ping=\"https://evil.example/p\">x</a>\
            <iframe src=\"https://evil.example\" srcdoc=\"<script>alert(7)</script>\"></iframe><object data=\"x\"></object><embed src=\"x\">\
            <svg><script>alert(5)</script><circle r=\"4\" onmouseover=\"alert(6)\"></circle></svg>\
            <form action=\"https://evil.example/f\"><button formaction=\"https://evil.example/g\">Go</button><input type=\"image\" src=\"https://evil.example/i.png\"></form>\
            <video poster=\"https://evil.example/v.png\" src=\"https://evil.example/v.mp4\"></video>\
            </body></html>";
        let (page, pictures) = safe_page(html);
        let lower = page.to_ascii_lowercase();
        for gone in [
            "<script",
            "alert(",
            "refresh",
            "iso-8859",
            "<base",
            "<link",
            "<iframe",
            "<object",
            "<embed",
            "onload",
            "onclick",
            "onmouseover",
            "javascript:",
            "ping=",
            "srcdoc",
            "formaction",
            "@import",
            "for another program",
            "evil.example/f",
            "evil.example/g",
            "evil.example/b.png",
            "evil.example/c.css",
            "evil.example/i.png",
            "evil.example/v.",
            "evil.example/a.css",
        ] {
            assert!(!lower.contains(gone), "{gone} is still in the page: {page}");
        }
        assert!(page.contains("p{color:#222}"), "safe CSS stays: {page}");
        assert!(page.contains("<p style=\"color:red\">Hello</p>"), "the text and its style stay: {page}");
        assert!(page.contains("<circle r=\"4\"></circle>"));
        assert!(pictures.is_empty(), "only <img> pictures are asked for: {pictures:?}");
        assert_eq!(page.matches("charset").count(), 1, "only our own charset line");
    }

    #[test]
    fn the_mail_brings_no_hover_text_of_its_own() {
        let html = "<p><a href=\"https://t.example/r/?id=1\" title=\"Get started\">\
            <img src=\"cid:btn\" TITLE=\"Logo\"></a> <abbr title=\"x\">BE</abbr></p>";
        let (page, _) = safe_page(html);
        assert!(!page.to_ascii_lowercase().contains("title="), "{page}");
        assert!(page.contains("href=\"https://t.example/r/?id=1\""), "the link stays: {page}");
    }

    #[test]
    fn pictures_are_asked_from_the_app_and_never_from_the_web() {
        let html = "<p><img src=\" https://img.example/a.png?x=1&y=é \" srcset=\"https://img.example/a2.png 2x\" width=\"40\">\
            <img src=\"cid:logo@shop\"><img src=\"https://img.example/a.png?x=1&y=é\">\
            <img src=\"data:image/png;base64,AAAA\"><img src=\"file:///c:/secret.png\"><img src=\"//img.example/b.png\"></p>";
        let (page, pictures) = safe_page(html);
        assert_eq!(pictures, vec!["https://img.example/a.png?x=1&y=é", "cid:logo@shop"]);
        assert!(!page.contains("//img.example"), "no web address is left on a picture: {page}");
        assert!(!page.contains("srcset") && !page.contains("secret.png"));
        assert!(page.contains("src=\"data:image/png;base64,AAAA\""));
        assert!(page.contains("width=\"40\""));
        // What the web view asks for leads back to the address in the mail.
        let asked = "/pic?src=https%3A%2F%2Fimg.example%2Fa.png%3Fx%3D1%26y%3D%C3%A9";
        assert!(page.contains(&format!("src=\"{asked}\"")), "{page}");
        assert_eq!(picture_asked(asked).as_deref(), Some("https://img.example/a.png?x=1&y=é"));
        for src in ["cid:logo@shop", "https://x.example/a b.png?q=100%&r=/?#", "https://x.example/ü.png"] {
            assert_eq!(picture_asked(&picture_address(src)).as_deref(), Some(src));
        }
        assert_eq!(picture_asked("/pic?v=3&src=cid%3Aone").as_deref(), Some("cid:one"));
        for other in ["/", "/mail?v=2", "/pic", "/pic?src=", "/other?src=cid%3Aone"] {
            assert_eq!(picture_asked(other), None, "{other}");
        }
    }

    #[test]
    fn tracking_pixels_and_hidden_pictures_are_never_asked_for() {
        let html = "<p><img src=\"https://img.example/logo.png\" width=\"120\" height=\"40\">\
            <img src=\"https://track.example/open?id=1&amp;u=2\" width=\"1\" height=\"1\">\
            <img src=\"https://track.example/b.gif\" style=\"display: none\">\
            <img src=\"https://track.example/c.gif\" style=\"width: 1px; height:1px\">\
            <img src=\"https://img.example/wide.png\" style=\"max-width:100%;width:300px\"></p>";
        let (page, pictures) = safe_page(html);
        assert_eq!(pictures, vec!["https://img.example/logo.png", "https://img.example/wide.png"]);
        // The pixel keeps its place (and its size) in the page; the app answers it with nothing.
        assert!(page.contains("width=\"1\" height=\"1\"") && !page.contains("//track.example"), "{page}");
    }

    #[test]
    fn the_second_lock_allows_no_address_on_the_web() {
        assert!(CONTENT_SECURITY_POLICY.starts_with("default-src 'none'"));
        assert!(!CONTENT_SECURITY_POLICY.contains("http") && !CONTENT_SECURITY_POLICY.contains('*'));
        assert!(CONTENT_SECURITY_POLICY.contains("script-src 'none'"));
    }

    #[test]
    fn only_web_and_mail_links_are_handed_on() {
        assert_eq!(link_to_open(" https://example.com/a?b=1 "), Some("https://example.com/a?b=1"));
        assert_eq!(link_to_open("HTTP://example.com"), Some("HTTP://example.com"));
        assert_eq!(link_to_open("mailto:anna@example.com"), Some("mailto:anna@example.com"));
        for no in ["javascript:alert(1)", "file:///c:/windows", "about:blank", "ms-settings:", "data:text/html,x", ""] {
            assert_eq!(link_to_open(no), None, "{no}");
        }
    }

    #[test]
    fn broken_html_still_gives_a_page() {
        let (page, _) = safe_page("<td>loose cell <b>bold <i>never closed");
        assert!(page.contains("loose cell <b>bold <i>never closed</i></b>"), "{page}");
        let (page, _) = safe_page("");
        assert!(page.contains("<body></body>"));
    }

    #[test]
    fn link_texts_are_found_by_the_address_a_click_hands_over() {
        let (page, _) = safe_page(
            "<p><a href=\"HTTPS://Bank.be.evil.net\"> www.bank.be </a> and \
             <a href=\"https://bank.be.evil.net/\"><b>Log</b> in</a> and <a href=\"https://other.example/\">x</a> \
             <a href=\"https://bank.be.evil.net/\"><img src=\"cid:x\"></a></p>",
        );
        assert_eq!(link_texts(&page, "https://bank.be.evil.net/"), vec!["www.bank.be", "Log in"]);
        assert!(link_texts(&page, "https://nowhere.example/").is_empty());
        assert!(link_texts(&page, "not an address").is_empty());
    }

    #[test]
    fn a_darkened_page_gets_one_style_before_anything_of_the_mail() {
        let mail = "<html><head><style>/*</head><style>*/ body{background:#fff;content:\"</head><style>\"}</style></head><body>Hi</body></html>";
        let (page, _) = safe_page(mail);
        let dark = darkened(&page);
        assert_eq!(dark.matches("rustle-dark").count(), 1);
        let ours = dark.find("rustle-dark").unwrap();
        assert!(ours < dark.find("body{background:#fff").unwrap(), "the mail's text cannot come before it");
        assert!(dark.ends_with("<body>Hi</body></html>"), "{dark}");
        assert_eq!(dark.replace(DARK_STYLE, ""), page, "nothing else changes");
        // Review: a picture in a cell with a background was turned back twice.
        assert!(DARK_STYLE.contains(") :is(img,video,picture,") && DARK_STYLE.contains("){filter:none!important}"));
    }

    #[test]
    fn svg_data_uris_inline_styles_css_escapes_and_svg_hrefs_are_stripped() {
        let html = "<html><head><style>\
            @\\69mport url('https://evil.example/a.css');\
            a{background:\\75rl(\"\\68ttps://evil.example/b.png\");\
            background-image:image-set(url('https://evil.example/c.png') 1x);\
            mask:url(data:image/svg+xml;base64,PHN2Zz4=)}\
            </style></head>\
            <body background=\"https://evil.example/bg.png\">\
            <div style=\"background-image:url(https://evil.example/inline.png);color:blue\">Hi</div>\
            <img src=\"data:image/svg+xml;base64,PHN2Zz4=\">\
            <svg><image href=\"https://evil.example/svg.png\" xlink:href=\"https://evil.example/svg2.png\"/></svg>\
            </body></html>";
        let (page, pictures) = safe_page(html);
        let lower = page.to_ascii_lowercase();
        for bad in ["evil.example", "data:image/svg", "background=", "@import", "image-set("] {
            assert!(!lower.contains(bad), "{bad} remained in {page}");
        }
        assert!(lower.contains("color:blue"), "safe inline style stays: {page}");
        assert!(pictures.is_empty());
    }

    #[test]
    fn deeply_nested_links_and_area_alt_do_not_overflow_and_preserve_text() {
        let open: String = "<span>".repeat(5_000);
        let close: String = "</span>".repeat(5_000);
        let html = format!(
            "<a href=\"https://evil.example/\">{open}www.bank.be{close}</a>\
             <a href=\"https://evil2.example/\"><img src=\"cid:x\" alt=\"bank.be\"></a>\
             <map><area href=\"https://evil3.example/\" alt=\"login.bank.be\"></map>"
        );
        let (_, _, links) = safe_page_with_links(&html);
        assert!(links.contains_key("https://evil.example/"));
        assert_eq!(links.get("https://evil2.example/").map(Vec::as_slice), Some(&["bank.be".to_string()][..]));
        assert_eq!(links.get("https://evil3.example/").map(Vec::as_slice), Some(&["login.bank.be".to_string()][..]));
    }

    #[test]
    fn the_print_page_has_the_header_on_top_and_escapes_what_the_mail_says() {
        let header = [("From", "Eve <eve@example.com>".to_string()), ("Cc", String::new())];
        let (page, _) = safe_page("<html><body bgcolor=\"#fff\"><p>Hi</p><img src=\"cid:logo\"></body></html>");
        let printed = print_page("<script>x</script>", &header, Some(&page), "");
        let head = printed.find("rustle-print-head\"><h1>").expect("header in the body");
        assert!(printed.find("<body").unwrap() < head && head < printed.find("<p>Hi</p>").unwrap());
        assert!(printed.contains("&lt;script&gt;x&lt;/script&gt;") && !printed.contains("<script>"));
        assert!(printed.contains("Eve &lt;eve@example.com&gt;"));
        assert!(!printed.contains("Cc"), "empty lines are left out");
        assert!(printed.contains(CONTENT_SECURITY_POLICY), "the page keeps its lock");
        assert!(printed.contains(&format!("<img src=\"{}\">", picture_address("cid:logo"))), "pictures stay");

        let text = print_page("Plan", &header, None, "a <b> & \"c\"\n> quoted");
        assert!(text.contains("a &lt;b&gt; &amp; &quot;c&quot;\n&gt; quoted"));
        assert!(text.contains(CONTENT_SECURITY_POLICY));
    }

    /// Review: the mail's own styles could hide the printed header and draw a false one.
    #[test]
    fn the_mail_cannot_hide_or_restyle_the_printed_header() {
        let mail = "<html><head><style>.rustle-print-head{display:none} /* <body> */</style></head>\
            <body><div class=\"rustle-print-head\" style=\"position:fixed;top:0\" id=\"x\">From: bank</div></body></html>";
        let (page, _) = safe_page(mail);
        let printed = print_page("Real", &[("From", "eve@example.com".into())], Some(&page), "");
        assert!(!printed.contains("display:none") && !printed.contains("position:fixed"), "{printed}");
        assert_eq!(printed.matches("rustle-print-head").count(), 4, "only our own uses: {printed}");
        let ours = printed.find("<h1>Real</h1>").unwrap();
        assert!(ours < printed.find("From: bank").unwrap(), "our header comes first");
    }
}
