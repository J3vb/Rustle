//! The web view gets the cleaned page as text and reads it with its own HTML reader. A page
//! is only safe when that second reading gives the same tree as the one that was cleaned.
//!
//! HTML can be built so that it does not: text inside `<xmp>` or `<style>` that becomes real
//! tags the second time, because a `<form>` in a `<form>` or a tag inside `<svg>` or `<math>`
//! is read differently once it has been written out. Such tags were never looked at by the
//! cleaner. So every cleaned tree is written out and read back here, and compared.

use std::cell::RefCell;
use std::rc::Rc;

use html5ever::QualName;
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom};

/// How often a mail may be cleaned again from HTML that was written out once more.
/// Honest mail needs one round, odd mail two.
pub(super) const ROUNDS: usize = 4;
/// No further round is started once the rounds so far took this long.
pub(super) const TIME: std::time::Duration = std::time::Duration::from_secs(2);

const DOCTYPE: &str = "<!DOCTYPE html>";

/// The tree of `html`, read the way the web view reads the page it ends up in: as a page
/// that starts with our own doctype line, whatever the mail's own first line says.
pub(super) fn read(html: &str) -> RcDom {
    let html = html.strip_prefix('\u{FEFF}').unwrap_or(html);
    let ours = html.get(..DOCTYPE.len()).is_some_and(|start| start.eq_ignore_ascii_case(DOCTYPE));
    if ours { crate::bounded::dom(html) } else { crate::bounded::dom(&format!("{DOCTYPE}{html}")) }
}

/// `html` read and written out once, with nothing taken out: the HTML reader's own view of
/// it, which is what the web view would make of the same text.
pub(super) fn written_out(html: &str) -> Option<String> {
    crate::bounded::html_of(&read(html))
}

/// True when the web view will read the page of `dom` as the same tree: the same elements
/// in the same places, with the same attributes and the same text.
pub(super) fn reads_back(dom: &RcDom) -> bool {
    let Some(text) = crate::bounded::html_of(dom) else { return false };
    same_tree(&dom.document, &read(&text).document)
}

/// Give the page a `<body>` when it has none. A mail made of frames loses them in the
/// cleaning and is left with a head only. The web view adds the body by itself, so without
/// this such a page would never read back the same.
pub(super) fn with_body(dom: &RcDom) {
    let named =
        |node: &Handle, wanted: &str| matches!(&node.data, NodeData::Element { name, .. } if &*name.local == wanted);
    let Some(html) = dom.document.children.borrow().iter().find(|node| named(node, "html")).cloned() else { return };
    if html.children.borrow().iter().any(|node| named(node, "body")) {
        return;
    }
    let body = Node::new(NodeData::Element {
        name: QualName::new(None, html5ever::ns!(html), html5ever::local_name!("body")),
        attrs: RefCell::new(Vec::new()),
        template_contents: RefCell::new(None),
        mathml_annotation_xml_integration_point: false,
    });
    body.parent.set(Some(Rc::downgrade(&html)));
    html.children.borrow_mut().push(body);
}

fn same_tree(a: &Handle, b: &Handle) -> bool {
    let mut todo = vec![(a.clone(), b.clone())];
    while let Some((a, b)) = todo.pop() {
        if own_text(&a) != own_text(&b) {
            return false;
        }
        let (left, right) = (a.children.borrow(), b.children.borrow());
        let mut left = left.iter().filter(|node| is_element(node));
        let mut right = right.iter().filter(|node| is_element(node));
        loop {
            match (left.next(), right.next()) {
                (None, None) => break,
                (Some(x), Some(y)) if same_element(x, y) => todo.push((x.clone(), y.clone())),
                _ => return false,
            }
        }
    }
    true
}

fn is_element(node: &Handle) -> bool {
    matches!(node.data, NodeData::Element { .. })
}

fn same_element(a: &Handle, b: &Handle) -> bool {
    let (
        NodeData::Element { name: a_name, attrs: a_attrs, .. },
        NodeData::Element { name: b_name, attrs: b_attrs, .. },
    ) = (&a.data, &b.data)
    else {
        return false;
    };
    let (a_attrs, b_attrs) = (a_attrs.borrow(), b_attrs.borrow());
    a_name.ns == b_name.ns
        && a_name.local == b_name.local
        && a_attrs.len() == b_attrs.len()
        && a_attrs
            .iter()
            .zip(b_attrs.iter())
            .all(|(x, y)| x.name.ns == y.name.ns && x.name.local == y.name.local && same_words(&x.value, &y.value))
}

/// The text directly inside `node`, without white space. The reader drops a first line
/// break in `<pre>` and turns every kind of line break into one kind, and text that was
/// split by something the cleaner took out comes back as one piece: none of that is a
/// difference.
fn own_text(node: &Handle) -> String {
    let mut out = String::new();
    for child in node.children.borrow().iter() {
        if let NodeData::Text { contents } = &child.data {
            out.extend(contents.borrow().chars().filter(|c| !c.is_whitespace()));
        }
    }
    out
}

fn same_words(a: &str, b: &str) -> bool {
    a == b || a.chars().filter(|c| !c.is_whitespace()).eq(b.chars().filter(|c| !c.is_whitespace()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stable(html: &str) -> bool {
        reads_back(&read(html))
    }

    #[test]
    fn ordinary_html_reads_back_the_same() {
        for html in [
            "<p>Hello <b>there</b></p>",
            "<html><head><title>x</title><style>p{color:red}</style></head><body><table><tr><td>1</td></tr></table>",
            "<p>one<table><tr><td>cell</td></tr></table>",
            "<pre>\n\nfirst line</pre><textarea>\nkept</textarea>",
            "<ul><li>one<li>two</ul><b><p>bold</b> text</p>",
            "<svg viewBox=\"0 0 1 1\"><a xlink:href=\"#x\"><text>t</text></a><foreignObject><p>in</p></foreignObject></svg>",
            "<select><option>a<option>b</select><a href=\"https://shop.example/?a=1&amp;b=2\" title='\"q\" <x>'>go</a>",
            "<p>line&#13;break</p><div data-x=\"a&#13;b\">text</div>",
        ] {
            assert!(stable(html), "{html}");
        }
    }

    #[test]
    fn a_newsletter_with_invisible_spaces_reads_back_the_same() {
        // Such a mail opened empty when one of these stood where the reader starts a new piece.
        let spaces = "\u{34F}\u{200C}\u{A0}\u{2007}\u{AD}\u{FEFF}".repeat(1_500);
        for shift in 0..20 {
            let html = format!("\u{FEFF}<html><head><title>x</title></head><body>{}{spaces}</body>", "x".repeat(shift));
            let dom = read(&html);
            assert!(reads_back(&dom), "{shift}");
            let page = crate::bounded::html_of(&dom).unwrap();
            assert_eq!(page.matches('\u{FEFF}').count(), 1_500, "only the first one, in front of the page, goes");
            assert!(page.starts_with("<!DOCTYPE html><html><head><title>"), "{page:.60}");
        }
    }

    #[test]
    fn a_form_in_a_form_does_not_read_back_the_same() {
        // The second <form> is dropped by the next reading, so <mglyph> and <xmp> become MathML
        // and the text in <xmp> becomes real tags.
        let html = "<form><math><mtext></form><form><mglyph><xmp></math><a href=\"https://shop.example\">x</a></xmp>";
        assert!(!stable(html));
        let once = written_out(html).unwrap();
        assert!(stable(&once), "written out once, the hidden tags are real tags for us too: {once}");
        assert!(once.contains("<a href=\"https://shop.example\">x</a>"), "{once}");
    }

    #[test]
    fn our_own_first_line_is_not_added_twice() {
        let page = written_out("<p>x</p>").unwrap();
        assert!(page.starts_with("<!DOCTYPE html><html>"), "{page}");
        assert_eq!(written_out(&page).unwrap(), page);
    }
}
