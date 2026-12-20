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

use crate::mime::OriginalPage;

mod embedded;
mod print_rules;

pub(crate) use embedded::{readable_cids, unusable_cids};

/// Keep an image-only ticket. If it cannot be verified on paper, isolate the
/// escaped alternative in its own part so sender styles cannot hide it.
pub(crate) fn keep_embedded_picture(parts: &mut Vec<String>, text: &str) -> bool {
    let style = match embedded::picture(parts) {
        Some(embedded::Picture::Verified) => return true,
        Some(embedded::Picture::ScreenOnly) => "<style media=screen>pre{display:none}</style>",
        Some(embedded::Picture::Unverified) => "",
        None => return false,
    };
    parts.push(format!("{style}<pre>{}</pre>", escape(text)));
    true
}

/// Sent with the page. Even if something slipped through the cleaning: no scripts, no
/// frames, no forms that send, and pictures only from the app itself or from inside the page.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'; \
     font-src data:; script-src 'none'; frame-src 'none'; object-src 'none'; media-src 'none'; \
     form-action 'none'; base-uri 'none'";

/// Where the web view asks for the pictures of the mail.
pub const PICTURE_PATH: &str = "/pic";

/// Comes first in the page, so the mail's own styles win over it.
const BASE_CSS: &str = "html{background:#fff;color:#1b1d22}\
body{margin:14px;font-family:\"Segoe UI\",Arial,Helvetica,sans-serif;font-size:14px;line-height:1.45;\
overflow-wrap:anywhere}";

/// The first lines of every page: the charset, the policy once more inside the page
/// itself (in case a web view does not read it from the answer), no looking up of the
/// names in links, and our base style.
fn base() -> String {
    format!(
        "<meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{CONTENT_SECURITY_POLICY}\">\
         <meta http-equiv=\"x-dns-prefetch-control\" content=\"off\"><style>{BASE_CSS}</style>"
    )
}

/// Elements that are taken out with everything in them.
fn is_banned(tag: &str, in_svg: bool) -> bool {
    let tag = tag.to_ascii_lowercase();
    matches!(
        tag.as_str(),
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
            | "set"
            | "animate"
            | "animatemotion"
            | "animatetransform"
            | "mpath"
            | "foreignobject"
    ) || (in_svg && tag == "title")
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
    let Some((dom, pictures)) = cleaned(html, View::Original) else {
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

/// The web view answers an unavailable picture with a transparent pixel, so
/// the browser cannot be relied on to show alt text. Keep the image as a
/// hidden sibling so selectors still see the same element order and types.
pub(crate) fn show_missing_alts(html: &mut String, missing: &std::collections::HashSet<&str>) {
    use markup5ever_rcdom::Node;

    let Some(dom) = parse_html(html) else { return };
    let mut changed = false;
    let mut todo = vec![dom.document.clone()];
    while let Some(node) = todo.pop() {
        let mut children = node.children.borrow_mut();
        let original = std::mem::take(&mut *children);
        children.reserve(original.len());
        for child in original {
            let alt = match &child.data {
                NodeData::Element { name, attrs, .. } if &*name.local == "img" => {
                    missing_alt(&mut attrs.borrow_mut(), missing)
                }
                NodeData::Element { .. } => {
                    todo.push(child.clone());
                    None
                }
                _ => None,
            };
            children.push(child);
            if let Some(alt) = alt {
                let text = Node::new(NodeData::Text { contents: std::cell::RefCell::new(alt.into()) });
                text.parent.set(Some(std::rc::Rc::downgrade(&node)));
                children.push(text);
                changed = true;
            }
        }
    }
    if changed {
        let mut out = Vec::new();
        let document: SerializableHandle = dom.document.clone().into();
        let opts = SerializeOpts { scripting_enabled: false, ..Default::default() };
        if serialize(&mut out, &document, opts).is_ok()
            && let Ok(result) = String::from_utf8(out)
        {
            *html = result;
        }
    }
}

fn missing_alt(attrs: &mut Vec<html5ever::Attribute>, missing: &std::collections::HashSet<&str>) -> Option<String> {
    let attr = |key: &str| attrs.iter().find(|a| &*a.name.local == key).map(|a| a.value.trim());
    if !attr("src").is_some_and(|src| missing.contains(src)) || is_element_hidden(attrs) || is_tiny_picture(attrs) {
        return None;
    }
    let alt = attr("alt").filter(|s| !s.is_empty())?.to_string();
    attrs.retain(|a| !matches!(&*a.name.local, "src" | "srcset" | "alt" | "style"));
    attrs.push(html5ever::Attribute {
        name: html5ever::QualName::new(None, Default::default(), "style".into()),
        value: "display:none!important".into(),
    });
    Some(alt)
}

/// Each MIME part is its own document. Resolve its visibility before joining the
/// bodies, so a selector in one part can never match an element in the next.
/// Keep one copy unless the sender asked for different content on paper.
pub(crate) fn safe_parts(parts: &[String]) -> OriginalPage {
    if let [part] = parts {
        let (html, pictures, links) = safe_page_with_links(part);
        return OriginalPage { html, pictures, links };
    }
    let media = "<style>@media screen{.rustle-paper{display:none}}@media print{.rustle-screen{display:none}}</style>";
    let html = format!("<!DOCTYPE html><html><head>{}{media}</head><body>", base());
    let mut page = OriginalPage { html, ..Default::default() };
    for part in parts {
        let screen = mixed_body(part, View::MixedScreen, &mut page);
        let paper = mixed_body(part, View::MixedPaper, &mut page);
        if screen == paper {
            page.html.push_str("<section>");
            page.html.push_str(&screen);
            page.html.push_str("</section>");
        } else {
            page.html.push_str("<section class=\"rustle-screen\">");
            page.html.push_str(&screen);
            page.html.push_str("</section><section class=\"rustle-paper\">");
            page.html.push_str(&paper);
            page.html.push_str("</section>");
        }
    }
    page.html.push_str("</body></html>");
    page
}

fn mixed_body(html: &str, view: View, page: &mut OriginalPage) -> String {
    let Some((dom, pictures)) = cleaned(html, view) else { return String::new() };
    for src in pictures {
        if !page.pictures.contains(&src) {
            page.pictures.push(src);
        }
    }
    for (url, texts) in extract_links_from_dom(&dom) {
        let names = page.links.entry(url).or_default();
        for text in texts {
            if !names.contains(&text) {
                names.push(text);
            }
        }
    }
    body_html(&dom)
}

#[derive(Default)]
pub(crate) struct ImageInfo {
    pub hidden: std::collections::HashSet<String>,
    /// An embedded candidate to check only if a readable text alternative would be lost.
    pub embedded: bool,
}

/// Inspect actual image elements, with HTML entities decoded by the same parser as the original page.
pub(crate) fn image_info(html: &str) -> ImageInfo {
    let Some(dom) = parse_html(html) else { return ImageInfo::default() };
    let mut found = ImageInfo::default();
    let mut todo = vec![(dom.document.clone(), false, false)];
    while let Some((node, ancestor_hidden, mut banned)) = todo.pop() {
        let mut this_hidden = ancestor_hidden;
        if let NodeData::Element { name, attrs, .. } = &node.data {
            let attrs = attrs.borrow();
            banned |= is_banned(&name.local, &*name.ns == "http://www.w3.org/2000/svg");
            this_hidden = ancestor_hidden || banned || is_element_hidden(&attrs);
            if str::eq_ignore_ascii_case(&name.local, "img")
                && let Some(src) = attrs.iter().find(|a| &*a.name.local == "src").map(|a| a.value.trim())
                && !src.is_empty()
            {
                if embedded::is_data_url(src) {
                    found.embedded |= !banned;
                } else if this_hidden || is_tiny_picture(&attrs) {
                    found.hidden.insert(src.to_string());
                }
            }
        }
        todo.extend(node.children.borrow().iter().rev().cloned().map(|c| (c, this_hidden, banned)));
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
    "<style id=\"rustle-dark\">html:root:root{filter:invert(1) hue-rotate(180deg)!important;background:#fff!important}",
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
    let style = format!("<style>{BASE_CSS}</style>");
    page.replacen(&style, &format!("{style}{DARK_STYLE}"), 1)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Original,
    MixedScreen,
    MixedPaper,
    /// Rebuild an already sanitized page with the print header above it.
    Print,
}

fn parse_html(html: &str) -> Option<RcDom> {
    let opts = ParseOpts {
        tree_builder: TreeBuilderOpts { scripting_enabled: false, ..Default::default() },
        ..Default::default()
    };
    parse_document(RcDom::default(), opts).from_utf8().read_from(&mut html.as_bytes()).ok()
}

fn cleaned(html: &str, view: View) -> Option<(RcDom, Vec<String>)> {
    let dom = parse_html(html)?;
    let internal_pictures = view == View::Print;
    let plain = view != View::Original;
    let resolved = match view {
        View::Original => Default::default(),
        View::MixedScreen => print_rules::prune_screen(&dom),
        View::MixedPaper | View::Print => print_rules::prune(&dom),
    };
    let mut pictures: Vec<String> = Vec::new();
    let mut todo = vec![(dom.document.clone(), false)];
    while let Some((node, ancestor_hidden)) = todo.pop() {
        node.children.borrow_mut().retain(|child| match &child.data {
            NodeData::Element { name, .. } => {
                let in_svg = &*name.ns == "http://www.w3.org/2000/svg";
                // After resolving visibility, no sender rules may affect sibling parts or the print header.
                let omit = plain && str::eq_ignore_ascii_case(&name.local, "style");
                !is_banned(&name.local, in_svg) && !omit
            }
            // Comments can hide markup for other mail programs; a doctype of the mail's
            // own choosing can switch the web view to an old layout mode.
            NodeData::Comment { .. } | NodeData::ProcessingInstruction { .. } | NodeData::Doctype { .. } => false,
            _ => true,
        });
        let mut this_hidden = ancestor_hidden;
        if let NodeData::Element { name, attrs, .. } = &node.data {
            let tag = str::to_ascii_lowercase(&name.local);
            let mut attrs = attrs.borrow_mut();
            // Check tracking dimensions before stripping inline styles from a mixed part.
            this_hidden = ancestor_hidden || is_element_hidden(&attrs);
            let unseen = tag == "img" && (this_hidden || is_tiny_picture(&attrs));
            // MathML can make any element a link the checks below never see; and an SVG link
            // with both `href` and `xlink:href` goes where `href` says, so the other one goes.
            let in_mathml = &*name.ns == "http://www.w3.org/1998/Math/MathML";
            let has_plain_href = attrs.iter().any(|a| &*a.name.local == "href" && a.name.ns.is_empty());
            attrs.retain(|a| &*a.name.local != "href" || !(in_mathml || (has_plain_href && !a.name.ns.is_empty())));
            attrs.retain(|a| {
                let key = str::to_ascii_lowercase(&a.name.local);
                let bad_link_href =
                    matches!(tag.as_str(), "a" | "area") && key == "href" && !is_safe_link_href(&a.value);
                let script_link = matches!(key.as_str(), "href" | "src" | "action" | "formaction" | "xlink:href")
                    && is_script_address(&a.value);
                let svg_external_ref = matches!(tag.as_str(), "image" | "use" | "feimage")
                    && matches!(key.as_str(), "href" | "xlink:href");
                !(key.starts_with("on")
                    || key == "srcset"
                    || key == "srcdoc"
                    || key == "download"
                    || key == "formaction"
                    || key == "background"
                    || (tag == "form" && key == "action")
                    || key == "ping"
                    // The mail's own hover text: the web view draws it as a second box on top
                    // of ours with the link's address, and it can say anything about a link.
                    || key == "title"
                    || bad_link_href
                    || script_link
                    || svg_external_ref
                    || (plain && matches!(key.as_str(), "style" | "class" | "id")))
            });
            if !plain {
                for a in attrs.iter_mut() {
                    if str::eq_ignore_ascii_case(&a.name.local, "style") {
                        let cleaned_css = clean_style(&a.value, false);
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
                        let cleaned_css = clean_style(&text, true);
                        if cleaned_css.as_str() != &**text {
                            *text = cleaned_css.into();
                        }
                    }
                }
            }
            if matches!(tag.as_str(), "img" | "input" | "source" | "video" | "audio" | "track" | "image") {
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
                    } else if internal_pictures && tag == "img" && src.starts_with(&format!("{PICTURE_PATH}?src=")) {
                        // Already an address inside the app (a page that was cleaned before).
                    } else if !(tag == "img" && is_safe_raster_data_image(&lower)) {
                        a.value = "".into();
                    }
                }
            }
        }
        todo.extend(node.children.borrow().iter().rev().cloned().map(|c| (c, this_hidden)));
    }
    // Only visible, non-tiny images reach this list. Once CSS is removed,
    // a superseded width=1 must not shrink a local ticket back to a pixel.
    for node in resolved.images {
        let NodeData::Element { attrs, .. } = &node.data else { continue };
        let mut attrs = attrs.borrow_mut();
        if attrs.iter().any(|a| &*a.name.local == "src" && embedded::is_data_url(a.value.trim())) {
            attrs.retain(|a| {
                !matches!(&*a.name.local, "width" | "height")
                    || !is_tiny_css_length(&a.value.trim_ascii().to_ascii_lowercase())
            });
        }
    }
    // Preserve crossed-out prices and their inline boundaries with fixed declarations
    // after removing sender styles, so they cannot change another part or the header.
    for (node, style) in resolved.formatting {
        if let NodeData::Element { attrs, .. } = &node.data {
            attrs.borrow_mut().push(html5ever::Attribute {
                name: html5ever::QualName::new(None, Default::default(), "style".into()),
                value: style.into(),
            });
        }
    }
    Some((dom, pictures))
}

/// Same list as the web view's `safe_image_mime` (icons are refused there, so they go here too).
fn is_safe_raster_data_image(lower: &str) -> bool {
    ["data:image/png", "data:image/jpeg", "data:image/jpg", "data:image/gif", "data:image/webp", "data:image/bmp"]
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
                if bytes[i + 1] == b'\r' && bytes.get(i + 2) == Some(&b'\n') {
                    out.push_str("\\\r\n");
                    i += 3;
                    continue;
                }
                let next = css[i + 1..].chars().next().unwrap_or(' ');
                out.push('\\');
                out.push(next);
                i += 1 + next.len_utf8();
                continue;
            }
            // Per CSS Syntax Level 3 §4.3.4, an unescaped newline ends a string as <bad-string-token>.
            if matches!(b, b'\n' | b'\r' | 0x0C) || b == q {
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
            // Never decode HTML-significant characters (<, >, /, &) so serialized <style> cannot break out.
            if let Some(ch) = ch
                && !matches!(ch, '"' | '\'' | '\\' | '(' | ')' | '<' | '>' | '/' | '&')
            {
                out.push(ch);
                i = next_i;
                continue;
            }
            // Kept as written, whole: an escaped quote or slash is part of a name, and must
            // not start a string or a comment here when it does not in the browser.
            let end = next_i.max(i + 1);
            out.push_str(&css[i..end]);
            i = end;
            continue;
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

fn clean_style(css: &str, for_style_tag: bool) -> String {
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
            let target_lower = target.to_ascii_lowercase();
            let safe = target.starts_with('#') || is_safe_raster_data_image(&target_lower);
            if !safe {
                out.push_str("none");
                i = close.map_or(css.len(), |end| rest + end + 1);
                continue;
            }
        }
        if lower[i..].starts_with("position")
            && !out.as_bytes().last().is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
            && let Some(end) = match_fixed_position(&lower[i..])
        {
            out.push_str("position: relative");
            i += end;
            continue;
        }
        let Some(ch) = css[i..].chars().next() else { break };
        if for_style_tag && ch == '<' {
            out.push_str("\\3c ");
        } else {
            out.push(ch);
        }
        i += ch.len_utf8();
    }
    out
}

/// Matches `position\s*:\s*(fixed|sticky)` at the start of `lower` and returns its byte length.
fn match_fixed_position(lower: &str) -> Option<usize> {
    let bytes = lower.as_bytes();
    let mut j = "position".len();
    while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
        j += 1;
    }
    if bytes.get(j) != Some(&b':') {
        return None;
    }
    j += 1;
    while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
        j += 1;
    }
    let val_len = if lower[j..].starts_with("fixed") {
        5
    } else if lower[j..].starts_with("sticky") {
        6
    } else {
        return None;
    };
    let end = j + val_len;
    if bytes.get(end).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_') {
        return None;
    }
    Some(end)
}

fn find_css_paren(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote = None;
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if matches!(b, b'\n' | b'\r' | 0x0C) || b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' => depth += 1,
            b')' if depth > 0 => depth -= 1,
            b')' => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// What is inside the `<body>` of a cleaned document, as HTML.
fn body_html(dom: &RcDom) -> String {
    let element = |node: &markup5ever_rcdom::Handle, tag: &str| matches!(&node.data, NodeData::Element { name, .. } if &*name.local == tag);
    let html = dom.document.children.borrow().iter().find(|n| element(n, "html")).cloned();
    let body = html.as_ref().and_then(|h| h.children.borrow().iter().find(|n| element(n, "body")).cloned());
    // The part loses its html and body wrappers when joined. Preserve only
    // the local strike already resolved by the cleaner on those two nodes.
    let struck = html.iter().chain(&body).any(|node| {
        let NodeData::Element { attrs, .. } = &node.data else { return false };
        attrs.borrow().iter().any(|a| &*a.name.local == "style" && &*a.value == "text-decoration:line-through")
    });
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
    let content = String::from_utf8(out).unwrap_or_default();
    if struck { format!(r#"<div style="text-decoration:line-through">{content}</div>"#) } else { content }
}

fn normalized_inline_style(attrs: &[html5ever::Attribute]) -> String {
    let raw = attrs
        .iter()
        .find(|a| str::eq_ignore_ascii_case(&a.name.local, "style"))
        .map(|a| normalize_css_for_scan(&a.value))
        .unwrap_or_default();
    raw.to_ascii_lowercase().chars().filter(|c| !c.is_ascii_whitespace()).collect()
}

fn is_element_hidden(attrs: &[html5ever::Attribute]) -> bool {
    if attrs.iter().any(|a| str::eq_ignore_ascii_case(&a.name.local, "hidden")) {
        return true;
    }
    let style = normalized_inline_style(attrs);
    style.contains("display:none")
        || style.contains("visibility:hidden")
        || style.contains("visibility:collapse")
        || style
            .split(';')
            .filter_map(|r| r.strip_prefix("opacity:"))
            .any(|v| v.trim_end_matches("!important").parse::<f32>().ok().is_some_and(|n| n <= 0.0))
}

fn is_tiny_css_length(v: &str) -> bool {
    let v = v.trim_end_matches("!important");
    if let Some(px) = v
        .strip_suffix("px")
        .or_else(|| (!v.ends_with('%') && v.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-')).then_some(v))
    {
        return px.parse::<f32>().ok().is_some_and(|n| n <= 3.0);
    }
    if let Some(pt) = v.strip_suffix("pt") {
        return pt.parse::<f32>().ok().is_some_and(|n| n <= 2.25);
    }
    // Zero in any unit (0em, 0rem, 0%, etc.) is also hidden.
    let num: String = v.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect();
    !num.is_empty() && num.parse::<f32>().ok().is_some_and(|n| n <= 0.0)
}

/// A tracking pixel is at most 3 pixels wide or high.
fn is_tiny_picture(attrs: &[html5ever::Attribute]) -> bool {
    let value = |name: &str| {
        attrs.iter().find(|a| str::eq_ignore_ascii_case(&a.name.local, name)).map(|a| a.value.to_ascii_lowercase())
    };
    let tiny = |name: &str| {
        value(name).and_then(|v| v.trim().trim_end_matches("px").trim().parse::<f32>().ok()).is_some_and(|n| n <= 3.)
    };
    let style = normalized_inline_style(attrs);
    let tiny_in_style = |name: &str| {
        style
            .split(';')
            .filter_map(|rule| rule.strip_prefix(name))
            .any(|v| v.strip_prefix(':').is_some_and(is_tiny_css_length))
    };
    tiny("width")
        || tiny("height")
        || tiny_in_style("width")
        || tiny_in_style("height")
        || tiny_in_style("max-width")
        || tiny_in_style("max-height")
}

fn is_safe_link_href(value: &str) -> bool {
    let v: String =
        value.chars().filter(|c| !c.is_whitespace() && !c.is_control()).collect::<String>().to_ascii_lowercase();
    v.starts_with("http://") || v.starts_with("https://") || v.starts_with("mailto:") || v.starts_with('#')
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
                // The plain `href` wins over `xlink:href`, as in the browser.
                let href = attrs
                    .iter()
                    .filter(|a| &*a.name.local == "href")
                    .min_by_key(|a| !a.name.ns.is_empty())
                    .map(|a| a.value.trim().to_string());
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
                // A link with no text (a picture button) is kept too: the scam check needs it.
                let list = found.entry(key).or_default();
                if !text.is_empty() && !list.contains(&text) {
                    list.push(text);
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
        Some(page) => cleaned(page, View::Print).map(|(dom, _)| body_html(&dom)).unwrap_or_default(),
        None => format!("<div class=\"rustle-print-text\">{}</div>", escape(text)),
    };
    format!("<!DOCTYPE html><html><head>{}{PRINT_STYLE}</head><body>{head}{mail}</body></html>", base())
}

#[cfg(test)]
#[path = "original_tests.rs"]
mod tests;
