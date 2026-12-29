//! A mail's own HTML, made safe to show in a web view ("original look").
//!
//! The page that comes out can do nothing by itself: no scripts, no frames, no page of
//! its own choosing, and it loads nothing from the internet. Every picture address is
//! turned into an address inside the app (`/pic?src=…`), so the web view asks Rustle for
//! it and Rustle decides, with the same rules as the clean view, whether that picture
//! was downloaded. The web view adds a second lock with [`CONTENT_SECURITY_POLICY`].

use std::collections::{HashMap, HashSet};

use html5ever::serialize::{SerializeOpts, serialize};
use markup5ever_rcdom::{NodeData, RcDom, SerializableHandle};

use crate::mime::OriginalPage;

mod css;
mod embedded;
mod links;
mod parts;
mod print_media;
mod print_rules;
mod rule_budget;
mod stable;

use css::{clean_style, normalize_css_for_scan};
pub(crate) use embedded::{readable_cids, unusable_cids};
use links::extract_links_from_dom;
pub use links::{link_texts, normalized_link_key};
pub(crate) use parts::safe_parts;
pub(crate) use print_media::{matches_media, may_match_pc};

/// Keep an image-only ticket. If it cannot be verified on paper, isolate the
/// escaped alternative in its own part so sender styles cannot hide it.
pub(crate) fn keep_embedded_picture(parts: &mut Vec<String>, text: &str) -> bool {
    let style = match embedded::picture(parts) {
        Some(embedded::Picture::Verified) => return true,
        Some(embedded::Picture::ScreenOnly) => "<style media=screen>pre{display:none}</style>",
        // Empty, but it keeps this from being taken for a plain part of the mail.
        Some(embedded::Picture::Unverified) => "<style></style>",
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

/// Elements that are taken out with everything in them: what runs or loads something, and
/// what the web view reads in a way of its own. Text in `<xmp>`, `<noembed>`, `<noframes>`
/// and `<plaintext>` is written out as it is, and inside `<math>` it becomes real tags.
/// A `<dialog>` lies on top of the page, and a `<template>` can give the page a second,
/// hidden tree. (`<noscript>` stays: the web view has scripts off, like the reading here,
/// so both read what is in it as ordinary tags.)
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
            | "math"
            | "xmp"
            | "noembed"
            | "noframes"
            | "plaintext"
            | "dialog"
            | "template"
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
pub fn safe_page_with_links(html: &str) -> (String, Vec<String>, HashMap<String, Vec<String>>) {
    match page_of(html) {
        Some(page) => (page.html, page.pictures, page.links),
        None => (format!("<html><head>{}</head><body></body></html>", base()), Vec::new(), Default::default()),
    }
}

/// `None` when the HTML cannot be made safe.
fn page_of(html: &str) -> Option<OriginalPage> {
    let (dom, pictures) = cleaned(html, View::Original, &rule_budget::RuleBudget::new())?;
    let links = extract_links_from_dom(&dom, &mut Default::default());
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
    Some(OriginalPage { html: format!("<!DOCTYPE html>{page}"), pictures, links, refused: false })
}

/// The web view answers an unavailable picture with a transparent pixel, so
/// the browser cannot be relied on to show alt text. Keep the image as a
/// hidden sibling so selectors still see the same element order and types.
pub(crate) fn show_missing_alts(html: &mut String, missing: &HashSet<&str>) {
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

fn missing_alt(attrs: &mut Vec<html5ever::Attribute>, missing: &HashSet<&str>) -> Option<String> {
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

#[derive(Default)]
pub(crate) struct ImageInfo {
    pub hidden: HashSet<String>,
    /// An embedded candidate to check only if a readable text alternative would be lost.
    pub embedded: bool,
}

/// Inspect actual image elements, with HTML entities decoded by the same parser as the original page.
pub(crate) fn image_info(dom: &RcDom) -> ImageInfo {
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

/// Every tree here is read within the limits of [`crate::bounded`].
fn parse_html(html: &str) -> Option<RcDom> {
    Some(crate::bounded::dom(html))
}

/// The cleaned tree of `html` and the pictures it asks for. Only a tree that the web view
/// will read back the same way is handed out ([`stable`]). When it would not, the mail is
/// first written out the way the HTML reader sees it, so what was hidden in it becomes
/// real tags for the cleaner too, and cleaned again from there.
fn cleaned(html: &str, view: View, budget: &rule_budget::RuleBudget) -> Option<(RcDom, Vec<String>)> {
    let mut html = std::borrow::Cow::Borrowed(html);
    let started = std::time::Instant::now();
    for _ in 0..stable::ROUNDS {
        let (dom, pictures) = cleaned_once(&html, view, budget);
        if stable::reads_back(&dom) {
            return Some((dom, pictures));
        }
        if started.elapsed() > stable::TIME {
            break;
        }
        tracing::info!("mail HTML reads differently once written out: cleaned again from what was written");
        html = std::borrow::Cow::Owned(stable::written_out(&html)?);
    }
    tracing::warn!("mail HTML keeps reading differently each time it is written out: not shown");
    None
}

fn cleaned_once(html: &str, view: View, budget: &rule_budget::RuleBudget) -> (RcDom, Vec<String>) {
    let dom = stable::read(html);
    let internal_pictures = view == View::Print;
    let plain = view != View::Original;
    let resolved = match view {
        View::Original => Default::default(),
        View::MixedScreen => print_rules::prune_screen(&dom, budget),
        View::MixedPaper | View::Print => print_rules::prune(&dom, budget),
    };
    let mut pictures: Vec<String> = Vec::new();
    let mut known: HashSet<String> = HashSet::new();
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
            // The mail's own CSS can show a `hidden` element; what is left of them after
            // pruning is shown, and the attribute would hide it again without that CSS.
            // `name` can stand in the way of the print page's own script
            // (`<img name="readyState">` replaces `document.readyState`).
            if plain {
                attrs.retain(|a| !matches!(&*a.name.local, "hidden" | "name"));
            }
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
                    // Without a script these still open a box on top of the page.
                    || key.starts_with("popover")
                    || matches!(key.as_str(), "command" | "commandfor" | "interestfor")
                    // The mail's own hover text: the web view draws it as a second box on top
                    // of ours with the link's address, and it can say anything about a link.
                    || key == "title"
                    || bad_link_href
                    || script_link
                    || svg_external_ref
                    || (plain && matches!(key.as_str(), "style" | "class" | "id")))
            });
            for a in attrs.iter_mut() {
                let key = &*a.name.local;
                if key.eq_ignore_ascii_case("style") || (is_drawing_style(key) && a.value.contains('(')) {
                    let cleaned_css = clean_style(&a.value);
                    if cleaned_css.as_str() != &*a.value {
                        a.value = cleaned_css.into();
                    }
                }
            }
            if tag == "style" && !plain {
                css::clean_sheet(&node);
            }
            if matches!(tag.as_str(), "img" | "input" | "source" | "video" | "audio" | "track" | "image") {
                for a in attrs.iter_mut().filter(|a| matches!(&*a.name.local, "src" | "poster")) {
                    let src = a.value.trim().to_string();
                    let lower = src.to_ascii_lowercase();
                    if tag == "img"
                        && (lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("cid:"))
                    {
                        a.value = picture_address(&src).into();
                        if !unseen && known.insert(src.clone()) {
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
    stable::with_body(&dom);
    (dom, pictures)
}

/// Attributes of a drawing (`<svg>`) that hold a style with an address: `fill="url(#a)"`.
fn is_drawing_style(key: &str) -> bool {
    let name = key.to_ascii_lowercase();
    matches!(name.as_str(), "fill" | "stroke" | "filter" | "mask" | "clip-path" | "cursor")
        || name.starts_with("marker")
}

/// Same list as the web view's `safe_image_mime` (icons are refused there, so they go here too).
fn is_safe_raster_data_image(lower: &str) -> bool {
    ["data:image/png", "data:image/jpeg", "data:image/jpg", "data:image/gif", "data:image/webp", "data:image/bmp"]
        .iter()
        .any(|prefix| lower.strip_prefix(prefix).is_some_and(|rest| rest.starts_with([';', ','])))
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
    let style = normalized_inline_style(attrs);
    let shown = style.split(';').any(|r| r.starts_with("display:") && !r.starts_with("display:none"));
    if !shown && attrs.iter().any(|a| str::eq_ignore_ascii_case(&a.name.local, "hidden")) {
        return true;
    }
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

/// One part of a mail for quoting in a new one: its style sheets and body, cleaned like
/// the page Rustle shows. Pictures are still named `/pic?src=…`.
pub(crate) fn quotable(html: &str) -> Option<(String, Vec<String>)> {
    let (dom, pictures) = cleaned(html, View::Original, &rule_budget::RuleBudget::new())?;
    Some((styles_html(&dom) + &body_html(&dom), pictures))
}

fn styles_html(dom: &RcDom) -> String {
    let mut out = Vec::new();
    let mut todo = vec![dom.document.clone()];
    while let Some(node) = todo.pop() {
        match &node.data {
            NodeData::Element { name, .. } if &*name.local == "body" => continue,
            NodeData::Element { name, .. } if &*name.local == "style" => {
                let handle: SerializableHandle = node.clone().into();
                let opts = SerializeOpts {
                    scripting_enabled: false,
                    traversal_scope: html5ever::serialize::TraversalScope::IncludeNode,
                    ..Default::default()
                };
                if serialize(&mut out, &handle, opts).is_err() {
                    return String::new();
                }
            }
            _ => todo.extend(node.children.borrow().iter().rev().cloned()),
        }
    }
    String::from_utf8(out).unwrap_or_default()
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
        Some(page) => cleaned(page, View::Print, &rule_budget::RuleBudget::new())
            .map(|(dom, _)| body_html(&dom))
            .unwrap_or_default(),
        None => format!("<div class=\"rustle-print-text\">{}</div>", escape(text)),
    };
    format!("<!DOCTYPE html><html><head>{}{PRINT_STYLE}</head><body>{head}{mail}</body></html>", base())
}

#[cfg(test)]
#[path = "original_tests.rs"]
mod tests;
