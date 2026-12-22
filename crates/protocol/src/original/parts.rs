//! A mail with several body parts, shown as one page.

use std::collections::HashSet;

use html5ever::serialize::{SerializeOpts, serialize};
use markup5ever_rcdom::{Handle, NodeData, RcDom, SerializableHandle};

use super::{OriginalPage, View, base, body_html, cleaned, extract_links_from_dom, page_of, rule_budget};

/// A text part of the mail, as `mime/body.rs` wraps it: no tags, so no CSS either.
fn is_plain(part: &str) -> bool {
    part.strip_prefix("<pre>").and_then(|rest| rest.strip_suffix("</pre>")).is_some_and(|text| !text.contains('<'))
}

/// One HTML part with only text around it (a mailing list's footer, a note after a picture)
/// keeps its look: the text is put into its page. `None` when there is more HTML than one.
fn styled_with_text(parts: &[String]) -> Option<OriginalPage> {
    let mut html = parts.iter().enumerate().filter(|(_, part)| !is_plain(part));
    let (at, styled) = html.next()?;
    if html.next().is_some() {
        return None;
    }
    // A refused part goes the long way round below, which refuses the whole mail.
    let OriginalPage { html: page, pictures, links, .. } = page_of(styled)?;
    // The cleaned page parses back to the same tree, so the text goes in as elements:
    // nothing left open in the mail can swallow it.
    let dom = crate::bounded::dom(&page);
    let body = child(&child(&dom.document, "html")?, "body")?;
    let text = |part: &String| -> Option<Vec<Handle>> {
        let dom: RcDom = crate::bounded::dom(part);
        let body = child(&child(&dom.document, "html")?, "body")?;
        Some(body.children.take())
    };
    let before: Vec<Handle> = parts[..at].iter().filter_map(text).flatten().collect();
    body.children.borrow_mut().splice(0..0, before);
    body.children.borrow_mut().extend(parts[at + 1..].iter().filter_map(text).flatten());
    let mut out = Vec::new();
    let document: SerializableHandle = dom.document.clone().into();
    let opts = SerializeOpts { scripting_enabled: false, ..Default::default() };
    serialize(&mut out, &document, opts).ok()?;
    let html = format!("<!DOCTYPE html>{}", String::from_utf8(out).ok()?);
    Some(OriginalPage { html, pictures, links, refused: false })
}

fn child(node: &Handle, tag: &str) -> Option<Handle> {
    node.children
        .borrow()
        .iter()
        .find(|n| matches!(&n.data, NodeData::Element { name, .. } if &*name.local == tag))
        .cloned()
}

/// Each MIME part is its own document. Resolve its visibility before joining the
/// bodies, so a selector in one part can never match an element in the next.
/// Keep one copy unless the sender asked for different content on paper.
pub(crate) fn safe_parts(parts: &[String]) -> OriginalPage {
    let refused = || OriginalPage { refused: true, ..Default::default() };
    if let [part] = parts {
        return page_of(part).unwrap_or_else(refused);
    }
    if let Some(page) = styled_with_text(parts) {
        return page;
    }
    let media = "<style>@media screen{.rustle-paper{display:none}}@media print{.rustle-screen{display:none}}</style>";
    let html = format!("<!DOCTYPE html><html><head>{}{media}</head><body>", base());
    let mut page = OriginalPage { html, ..Default::default() };
    let budget = rule_budget::RuleBudget::new();
    let mut known = Known::default();
    for part in parts {
        let screen = mixed_body(part, View::MixedScreen, &mut page, &mut known, &budget);
        let paper = mixed_body(part, View::MixedPaper, &mut page, &mut known, &budget);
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
    if page.refused {
        // Showing the other parts alone would drop words without saying so.
        return refused();
    }
    page.html.push_str("</body></html>");
    page
}

/// What the page already lists, to list everything once.
#[derive(Default)]
struct Known {
    pictures: HashSet<String>,
    /// A link's address with a text shown for it.
    texts: HashSet<(String, String)>,
    room: super::links::Room,
}

fn mixed_body(
    html: &str,
    view: View,
    page: &mut OriginalPage,
    known: &mut Known,
    budget: &rule_budget::RuleBudget,
) -> String {
    let Some((dom, pictures)) = cleaned(html, view, budget) else {
        page.refused = true;
        return String::new();
    };
    for src in pictures {
        if known.pictures.insert(src.clone()) {
            page.pictures.push(src);
        }
    }
    for (url, texts) in extract_links_from_dom(&dom, &mut known.room) {
        let names = page.links.entry(url.clone()).or_default();
        for text in texts {
            if known.texts.insert((url.clone(), text.clone())) {
                names.push(text);
            }
        }
    }
    body_html(&dom)
}
