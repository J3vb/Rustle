//! Getting a mail's HTML ready for the text converter, which must never see anything it can
//! choke on. The converter used to read the mail's own style sheet: a few bytes of CSS could
//! keep it busy forever, some rules made it panic, and a table cell that spans rows could too.
//!
//! So Rustle works out here what the mail's styles hide, with a limit on the work, and takes
//! that out of the page. The converter gets a page without styles, without cells that span,
//! without bold in bold in bold or a quote in a quote a hundred deep and without addresses of
//! many kilobytes.

use std::collections::HashSet;
use std::rc::Rc;

use html5ever::tendril::StrTendril;
use html5ever::{Attribute, QualName};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom};

use super::super::text::MAX_LINES;
use crate::rows;
use rules::{Keys, MAX_CSS, Rules, Space, said, sheet_of, without_comments};

mod rules;

/// Bold in italic in a link and so on. A wrapper deeper than this goes, its text stays.
const MAX_MARKS: usize = 12;
/// Quotes, lists and headings inside each other. The converter puts the marks of every level
/// in front of every line, so deeper ones become plain blocks.
const MAX_NESTS: usize = 20;
/// The converter puts the number of a list item in front of its line: no longer than this.
const MAX_START_DIGITS: usize = 6;
/// A longer link or picture address is left out of the text view.
const MAX_ADDRESS: usize = 4096;
/// The converter copies a link's address for every piece of text in it. All copies together.
const MAX_LINK_BYTES: usize = 8 * 1024 * 1024;

/// Marks an element whose text keeps its line breaks, for [`WHITE_SPACE_CSS`].
const WHITE_SPACE: &str = "rustle-ws";
/// The only style rules the converter gets: our own.
pub(super) const WHITE_SPACE_CSS: &str =
    "[rustle-ws=pre]{white-space:pre}[rustle-ws=wrap]{white-space:pre-wrap}[rustle-ws=normal]{white-space:normal}";
/// Stands in for a picture address that is too long to pass on. Not a picture the text view shows.
const NO_ADDRESS: &str = "data:,";

fn tag_of(node: &Handle) -> Option<&str> {
    match &node.data {
        NodeData::Element { name, .. } => Some(&*name.local),
        _ => None,
    }
}

/// Elements the converter keeps a note of for every piece of text inside them.
fn is_mark(tag: &str) -> bool {
    matches!(tag, "a" | "em" | "i" | "ins" | "strong" | "b" | "s" | "del" | "code" | "pre")
}

fn attribute(name: &str, value: &str) -> Attribute {
    Attribute { name: QualName::new(None, Default::default(), name.into()), value: value.into() }
}

/// How many levels of marks in front of its lines the element adds.
fn nest_of(tag: &str) -> usize {
    usize::from(matches!(tag, "blockquote" | "ul" | "ol" | "dd" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"))
}

/// An element with this name and these children. The name of an element cannot be changed.
fn element(tag: &str, attrs: Vec<Attribute>, children: Vec<Handle>) -> Handle {
    let name = QualName::new(None, "http://www.w3.org/1999/xhtml".into(), tag.into());
    let node = Node::new(NodeData::Element {
        name,
        attrs: attrs.into(),
        template_contents: Default::default(),
        mathml_annotation_xml_integration_point: false,
    });
    for child in &children {
        child.parent.set(Some(Rc::downgrade(&node)));
    }
    *node.children.borrow_mut() = children;
    node
}

/// The same element under another name.
fn renamed(node: &Handle, tag: &str) -> Handle {
    let attrs = match &node.data {
        NodeData::Element { attrs, .. } => std::mem::take(&mut *attrs.borrow_mut()),
        _ => Vec::new(),
    };
    let children = std::mem::take(&mut *node.children.borrow_mut());
    node.parent.set(None);
    element(tag, attrs, children)
}

/// What to do with one child while its parent is tidied.
enum Fate {
    Keep,
    Drop,
    /// The element goes, what is in it moves up in its place.
    Unwrap,
    /// The element gets another name.
    Rename(&'static str),
}

struct Walk {
    rules: Rules,
    /// Classes some rule of the mail hides, for [`crate::rows`].
    hiding: HashSet<String>,
    link_bytes: usize,
    links_off: bool,
    kept: usize,
    /// Line breaks seen in text that keeps them.
    breaks: usize,
    cut: bool,
}

/// Where the walk is: an element, how many marks are around it, and the links it is in.
struct Place {
    node: Handle,
    depth: usize,
    marks: usize,
    nests: usize,
    /// Text here keeps its line breaks.
    pre: bool,
    link: Option<(Handle, usize)>,
}

/// What [`for_text`] made of a page.
pub(super) struct Prepared {
    /// How many elements and pieces of text are left.
    pub(super) size: usize,
    /// Lines past the limit were taken out.
    pub(super) cut: bool,
}

/// Whether the text in a kept element keeps its line breaks.
fn keeps_breaks(node: &Handle, inherited: bool) -> bool {
    let NodeData::Element { name, attrs, .. } = &node.data else { return inherited };
    match attrs.borrow().iter().find(|a| &*a.name.local == WHITE_SPACE) {
        Some(asked) => &*asked.value != "normal",
        None => inherited || &*name.local == "pre",
    }
}

/// Take out what the mail's styles hide and what the converter cannot take, and with
/// `join_rows` put the short table rows of what is left on one line.
pub(super) fn for_text(dom: &RcDom, join_rows: bool) -> Prepared {
    // Looked up before the walk, which takes the style sheets out.
    let hiding = if join_rows { rows::hiding_classes(&dom.document) } else { HashSet::new() };
    let mut walk =
        Walk { rules: Rules::default(), hiding, link_bytes: 0, links_off: false, kept: 0, breaks: 0, cut: false };
    let mut todo = vec![dom.document.clone()];
    let mut css = 0;
    while let Some(node) = todo.pop() {
        if tag_of(&node) == Some("style")
            && css < MAX_CSS
            && let Some(only_shows) = sheet_of(&node)
        {
            let text: String = node
                .children
                .borrow()
                .iter()
                .filter_map(|child| match &child.data {
                    NodeData::Text { contents } => Some(contents.borrow().to_string()),
                    _ => None,
                })
                .collect();
            css += text.len();
            walk.rules.read(&text, only_shows);
        }
        todo.extend(node.children.borrow().iter().rev().cloned());
    }
    let mut path: Vec<Keys> = Vec::new();
    let mut todo = vec![Place { node: dom.document.clone(), depth: 0, marks: 0, nests: 0, pre: false, link: None }];
    while let Some(place) = todo.pop() {
        path.truncate(place.depth);
        let depth = match Keys::of(&place.node) {
            Some(keys) => {
                path.push(keys);
                place.depth + 1
            }
            None => place.depth,
        };
        let children = std::mem::take(&mut *place.node.children.borrow_mut());
        let mut waiting: Vec<Handle> = children.into_iter().rev().collect();
        let mut kept = Vec::with_capacity(waiting.len());
        let mut below = Vec::new();
        while let Some(child) = waiting.pop() {
            let marks = place.marks + usize::from(tag_of(&child).is_some_and(is_mark));
            let nests = place.nests + tag_of(&child).map_or(0, nest_of);
            let child = match walk.fate(&child, &path, &place, marks, nests) {
                Fate::Drop => {
                    child.parent.set(None);
                    continue;
                }
                Fate::Unwrap => {
                    for inner in std::mem::take(&mut *child.children.borrow_mut()).into_iter().rev() {
                        inner.parent.set(Some(Rc::downgrade(&place.node)));
                        waiting.push(inner);
                    }
                    child.parent.set(None);
                    continue;
                }
                Fate::Rename(tag) => {
                    let new = renamed(&child, tag);
                    new.parent.set(Some(Rc::downgrade(&place.node)));
                    new
                }
                Fate::Keep => child,
            };
            walk.kept += 1;
            if tag_of(&child).is_some() {
                let link = walk.link_of(&child, &place).or_else(|| place.link.clone());
                let pre = keeps_breaks(&child, place.pre);
                below.push(Place { node: child.clone(), depth, marks, nests, pre, link });
            }
            kept.push(child);
        }
        *place.node.children.borrow_mut() = kept;
        todo.extend(below.into_iter().rev());
    }
    // After the walk: text of other cells never moves into a cell that is taken out, and the
    // style rules see the page as it was.
    if join_rows {
        let joined = rows::join_short_rows(dom, &walk.hiding);
        if joined > 0 {
            tracing::debug!(rows = joined, "short table rows put on one line");
        }
    }
    keep_what_the_converter_drops(dom);
    Prepared { size: walk.kept, cut: walk.cut }
}

/// The converter leaves out a table's footer and caption without a word, and everything in
/// a numbered list or a list of terms that is not an item of it. A browser shows it all, so
/// those get a shape the converter reads. After the walk: the mail's style rules are about
/// the page as it was. The `style` attributes, kept for the rows, go here too.
fn keep_what_the_converter_drops(dom: &RcDom) {
    let mut todo = vec![dom.document.clone()];
    while let Some(node) = todo.pop() {
        for child in node.children.borrow_mut().iter_mut() {
            if let NodeData::Element { attrs, .. } = &child.data {
                attrs.borrow_mut().retain(|a| !matches!(&*a.name.local, "style" | rows::LEFT_OUT));
            }
            if let Some(new) = readable(tag_of(&node), child) {
                new.parent.set(Some(Rc::downgrade(&node)));
                *child = new;
            }
            todo.push(child.clone());
        }
    }
}

/// What to put in the place of an element the converter would drop text of, or choke on.
fn readable(parent: Option<&str>, node: &Handle) -> Option<Handle> {
    let tag = tag_of(node)?;
    // Joining rows takes tables apart, and what was part of one can be left without it. Its
    // text is then just text.
    let in_place = match tag {
        "caption" | "tbody" | "thead" | "tfoot" => parent == Some("table"),
        "tr" => matches!(parent, Some("tbody" | "thead")),
        "td" | "th" => parent == Some("tr"),
        _ => true,
    };
    if !in_place {
        return Some(renamed(node, "span"));
    }
    match tag {
        "tfoot" => Some(renamed(node, "tbody")),
        // A row of its own, with one cell.
        "caption" => {
            let cell = renamed(node, "td");
            Some(element("tbody", Vec::new(), vec![element("tr", Vec::new(), vec![cell])]))
        }
        "ol" if has_loose_content(node, &["li"]) => Some(renamed(node, "div")),
        "dl" if has_loose_content(node, &["dt", "dd"]) => Some(renamed(node, "div")),
        _ => None,
    }
}

/// Whether a list holds text or an element with something in it that is not one of `items`.
fn has_loose_content(list: &Handle, items: &[&str]) -> bool {
    list.children.borrow().iter().any(|child| match &child.data {
        NodeData::Text { contents } => !contents.borrow().trim().is_empty(),
        NodeData::Element { name, .. } => {
            let tag = &*name.local;
            !items.contains(&tag) && (tag == "img" || !child.children.borrow().is_empty())
        }
        _ => false,
    })
}

impl Walk {
    fn fate(&mut self, child: &Handle, path: &[Keys], place: &Place, marks: usize, nests: usize) -> Fate {
        let NodeData::Element { name, attrs, .. } = &child.data else {
            return match &child.data {
                NodeData::Text { contents } => {
                    self.count_link_text(place);
                    if place.pre {
                        self.limit_lines(&mut contents.borrow_mut());
                    }
                    Fate::Keep
                }
                NodeData::Doctype { .. } => Fate::Keep,
                _ => Fate::Drop,
            };
        };
        let tag = &*name.local;
        if matches!(tag, "style" | "script") {
            return Fate::Drop;
        }
        let inline = attrs
            .borrow()
            .iter()
            .find(|a| &*a.name.local == "style")
            .map(|a| said(&without_comments(&a.value)))
            .unwrap_or_default();
        let effect = Keys::of(child).map(|keys| self.rules.effect_on(&keys, path, &inline)).unwrap_or_default();
        if effect.hide {
            rows::note_left_out(&place.node, child, &self.hiding);
            return Fate::Drop;
        }
        if is_mark(tag) && marks > MAX_MARKS {
            return Fate::Unwrap;
        }
        let mut attrs = attrs.borrow_mut();
        attrs.retain(|a| !matches!(&*a.name.local, "rowspan" | "colspan" | WHITE_SPACE | rows::LEFT_OUT));
        for a in attrs.iter_mut().filter(|a| a.value.len() > MAX_ADDRESS) {
            match &*a.name.local {
                "src" => a.value = NO_ADDRESS.into(),
                "href" | "alt" | "title" => a.value = "".into(),
                _ => {}
            }
        }
        if tag == "ol" {
            attrs.retain(|a| &*a.name.local != "start" || a.value.trim().len() <= MAX_START_DIGITS);
        }
        if tag == "a" {
            attrs.retain(|a| &*a.name.local != "href" || !(self.links_off || a.value.is_empty()));
        }
        if let Some(space) = effect.space {
            let value = match space {
                Space::Pre => "pre",
                Space::PreWrap => "wrap",
                Space::Normal => "normal",
            };
            attrs.push(attribute(WHITE_SPACE, value));
        }
        // A list of terms adds no marks itself, but its `dd` does, and the converter shows
        // nothing but `dt` and `dd` of it: both go at the same depth.
        if nest_of(tag) > 0 && nests > MAX_NESTS || tag == "dl" && nests >= MAX_NESTS {
            return Fate::Rename("div");
        }
        Fate::Keep
    }

    /// The converter makes a line of every break in such text, far more than a mail shows.
    fn limit_lines(&mut self, text: &mut StrTendril) {
        let room = (MAX_LINES + 1).saturating_sub(self.breaks);
        if let Some((at, _)) = text.match_indices('\n').nth(room) {
            *text = StrTendril::from(&text[..at]);
            (self.breaks, self.cut) = (MAX_LINES + 1, true);
        } else {
            self.breaks += text.matches('\n').count();
        }
    }

    /// The link this element is, with the length of its address and of those of the links around it.
    fn link_of(&self, node: &Handle, place: &Place) -> Option<(Handle, usize)> {
        let NodeData::Element { name, attrs, .. } = &node.data else { return None };
        if &*name.local != "a" {
            return None;
        }
        let length = attrs.borrow().iter().find(|a| &*a.name.local == "href").map(|a| a.value.len())?;
        Some((node.clone(), length + place.link.as_ref().map_or(0, |(_, outer)| *outer)))
    }

    /// A piece of text in a link costs the converter a copy of the address. When the copies
    /// of all links together get too many, the links whose text comes after that are plain text.
    fn count_link_text(&mut self, place: &Place) {
        let Some((link, length)) = &place.link else { return };
        self.link_bytes = self.link_bytes.saturating_add(*length);
        if self.link_bytes <= MAX_LINK_BYTES {
            return;
        }
        if !self.links_off {
            self.links_off = true;
            tracing::warn!("too much link text in one mail: the rest of its links are shown as plain text");
        }
        if let NodeData::Element { attrs, .. } = &link.data {
            attrs.borrow_mut().retain(|a| &*a.name.local != "href");
        }
    }
}

/// The text of the page, a line per block, for when the converter is not used: the mail is
/// too large for it, or it gave up.
pub(super) fn text_of(dom: &RcDom) -> String {
    let mut out = String::new();
    let mut todo = vec![dom.document.clone()];
    while let Some(node) = todo.pop() {
        match &node.data {
            NodeData::Text { contents } => {
                let text = contents.borrow();
                if text.starts_with(char::is_whitespace) {
                    out.push(' ');
                }
                let mut words = text.split_whitespace();
                if let Some(first) = words.next() {
                    out.push_str(first);
                    for word in words {
                        out.push(' ');
                        out.push_str(word);
                    }
                    if text.ends_with(char::is_whitespace) {
                        out.push(' ');
                    }
                }
            }
            NodeData::Element { name, .. } => {
                let tag = &*name.local;
                if matches!(tag, "head" | "title" | "style" | "script" | "template" | "svg" | "math") {
                    continue;
                }
                if matches!(tag, "td" | "th") {
                    out.push(' ');
                } else if !matches!(
                    tag,
                    "a" | "abbr"
                        | "b"
                        | "big"
                        | "code"
                        | "del"
                        | "em"
                        | "font"
                        | "i"
                        | "img"
                        | "ins"
                        | "s"
                        | "small"
                        | "span"
                        | "strike"
                        | "strong"
                        | "sub"
                        | "sup"
                        | "tt"
                        | "u"
                        | "html"
                        | "body"
                        | "tbody"
                ) {
                    out.push('\n');
                }
            }
            _ => {}
        }
        todo.extend(node.children.borrow().iter().rev().cloned());
    }
    let lines: Vec<String> = out.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    let mut text = String::new();
    for line in lines.iter().filter(|line| !line.is_empty()) {
        text.push_str(line);
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepared(html: &str) -> String {
        let dom = crate::bounded::dom(html);
        for_text(&dom, false);
        let page = crate::bounded::html_of(&dom).unwrap();
        let from = page.find("<body>").map_or(0, |at| at + 6);
        page[from..page.rfind("</body>").unwrap_or(page.len())].to_string()
    }

    #[test]
    fn what_the_style_sheet_hides_is_taken_out() {
        let html = "<style>.pre,#x, td.gone ,[data-hide] , div > p.direct, .a .b i{display:none}\
                    .flat{max-height:0;overflow:hidden} .tall{height:0} .keep{display:block}</style>\
                    <p class='pre'>one</p><p id=x>two</p><table><tr><td class=gone>three</td><td>3</td></tr></table>\
                    <p data-hide>four</p><div><p class='b direct'>five</p><span><p class=direct>5</p></span></div>\
                    <div class=a><u><b class=b><em><i>six</i></em></b></u><i>6</i></div>\
                    <p class=flat>seven</p><p class=tall>7</p><p class=keep style='DISPLAY : None !important'>eight</p>\
                    <p style='height:0px;overflow:hidden'>nine</p><p style='/* display:none */color:red'>9</p>";
        assert_eq!(
            prepared(html),
            "<table><tbody><tr><td>3</td></tr></tbody></table><div><span><p class=\"direct\">5</p></span></div>\
             <div class=\"a\"><u><b class=\"b\"><em></em></b></u><i>6</i></div><p class=\"tall\">7</p><p>9</p>"
        );
    }

    #[test]
    fn rules_the_view_does_not_follow_hide_nothing() {
        // Inside @media, with a pseudo-class or a sibling: left alone, and what follows still counts.
        let html = "<style>@media (max-width:600px){.m{display:none}} a:hover, .n + .o, p:nth-child(99999999999) , > p\
                    {display:none} @import 'x;y{'; .last{display:none}</style>\
                    <p class=m>one</p><a>two</a><p class=n>3</p><p class=o>three</p><p class=last>four</p>";
        assert_eq!(prepared(html), "<p class=\"m\">one</p><a>two</a><p class=\"n\">3</p><p class=\"o\">three</p>");
    }

    /// The words left of a page whose paragraphs are named by class, under this style sheet.
    fn left(css: &str, classes: &[&str]) -> String {
        let body: String =
            classes.iter().map(|class| format!("<p class=\"{class}\" data-n=\"2\">{class}</p>")).collect();
        let dom = crate::bounded::dom(&format!("<style>{css}</style>{body}"));
        for_text(&dom, false);
        text_of(&dom).split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_rule_a_browser_would_drop_hides_nothing_here_either() {
        // Showing a line too many is harmless. Hiding one a browser shows loses mail text.
        for (css, classes, shown) in [
            (".a{display:none}} .b{display:none}", &["a", "b", "c"][..], "b c"),
            (".a, :bogus(x){display:none} .b{display:none}", &["a", "b", "c"], "a c"),
            (".a{x:\"/*\"} .b{color:red} .c{y:\"*/\";display:none}", &["a", "b", "c"], "a b"),
            (".a{x:\"a;display:none;b\"} .b{x:'}';display:none}", &["a", "b", "c"], "a c"),
            (
                ".1a{display:none} #1a{display:none} .-1a{display:none} .--a{display:none}",
                &["1a", "-1a", "--a"],
                "1a -1a",
            ),
            ("[data-n=2]{display:none}", &["a"], "a"),
            ("[data-n=\"2\"]{display:none}", &["a"], ""),
            ("[data-n='2' i]{display:none} [data-n^='2']{display:none}", &["a"], "a"),
            (".a{display:none !bogus} .b{display:none ! IMPORTANT}", &["a", "b", "c"], "a c"),
            (".a{height:0%;overflow:hidden} .b{height:0pt;overflow:hidden}", &["a", "b", "c"], "a c"),
            (".a{x:(} .b{display:none}", &["a", "b"], "a b"),
            (".a[x{display:none} .b{display:none}", &["a", "b"], "a b"),
            (".a{ .b{color:red} display:none} .c{display:none}", &["a", "b", "c"], "a b"),
            ("; .a{display:none} .b{display:none}", &["a", "b", "c"], "a c"),
            ("@import 'x'; .a{display:none}", &["a", "b"], "b"),
            (".a\\{x{display:none} .b{display:none}", &["a", "b", "c"], "a c"),
            (".a{display:none", &["a", "b"], "a b"),
        ] {
            assert_eq!(left(css, classes), shown, "{css}");
        }
    }

    #[test]
    fn line_breaks_are_kept_where_the_mail_asks() {
        let html = "<style>.code{white-space:pre}.code{white-space:pre-wrap}</style>\
                    <p class=code>a</p><p class=code style='white-space:normal'>b</p><p style='white-space: PRE' rustle-ws=x>c</p>";
        assert_eq!(
            prepared(html),
            "<p class=\"code\" rustle-ws=\"wrap\">a</p><p class=\"code\" rustle-ws=\"normal\">b</p><p rustle-ws=\"pre\">c</p>"
        );
    }

    #[test]
    fn the_converter_gets_no_spans_no_long_addresses_and_no_deep_marks() {
        let long = "x".repeat(MAX_ADDRESS + 1);
        let html = format!(
            "<table><tr><td colspan=2 rowspan=3 style='color:red'>a</td></tr></table>\
             <a href='https://example.org/{long}'>b</a><img src='https://example.org/{long}' alt=c>\
             <a href='https://example.org/ok'>d</a><script>e</script><!-- f -->{}g",
            "<b>".repeat(40)
        );
        let out = prepared(&html);
        assert!(out.starts_with(
            "<table><tbody><tr><td>a</td></tr></tbody></table><a>b</a><img src=\"data:,\" alt=\"c\">\
             <a href=\"https://example.org/ok\">d</a><b><b>"
        ));
        assert_eq!(out.matches("<b>").count(), MAX_MARKS);
        assert!(out.contains("<b>g</b>"));
    }

    #[test]
    fn many_rules_against_many_elements_stop_at_the_limit() {
        // 4,000 rules that all have to look up from 4,000 paragraphs: 16 million checks without a limit.
        let html = format!(
            "<style>{}</style>{}<p class=z>last</p>",
            "u p{display:none}".repeat(4_000),
            "<p>x</p>".repeat(4_000)
        );
        let started = std::time::Instant::now();
        let dom = crate::bounded::dom(&html);
        let kept = for_text(&dom, false).size;
        assert!(kept > 8_000 && started.elapsed().as_secs() < 20, "{kept} kept in {:?}", started.elapsed());
    }

    #[test]
    fn a_selector_of_many_parts_on_a_deep_page_is_cheap() {
        // The 419 bytes that kept the old converter busy for ever (review 22 Dec 2026, A1).
        let html = format!("<style>zz {}p{{display:none}}</style>{}<p>hi</p>", "div ".repeat(20), "<div>".repeat(60));
        let started = std::time::Instant::now();
        assert!(prepared(&html).contains("<p>hi</p></div>"));
        assert!(started.elapsed().as_secs() < 5);
        let hidden =
            format!("<style>div {}p{{display:none}}</style>{}<p>hi</p>", "div ".repeat(20), "<div>".repeat(60));
        assert!(!prepared(&hidden).contains("hi"));
        let too_few =
            format!("<style>div {}p{{display:none}}</style>{}<p>hi</p>", "div ".repeat(20), "<div>".repeat(20));
        assert!(prepared(&too_few).contains("hi"));
    }

    #[test]
    fn a_link_with_text_in_thousands_of_pieces_becomes_plain_text() {
        let address = format!("https://example.org/{}", "a".repeat(4_000));
        let html =
            format!("<a href='{address}'>{}</a><a href='https://example.org/'>later</a>", "<u>x</u>".repeat(5_000));
        let out = prepared(&html);
        assert!(out.starts_with("<a><u>x</u>") && out.ends_with("<a>later</a>"), "{}", &out[..80]);
    }

    #[test]
    fn the_plain_text_of_a_page_has_a_line_per_block() {
        let dom = crate::bounded::dom(
            "<title>no</title><p>One  <b>two</b>\n three</p><div>four<br>five</div>\
             <table><tr><td>a</td><td>b</td></tr><tr><td>c</td></tr></table><ul><li>six</li></ul>",
        );
        assert_eq!(text_of(&dom), "One two three\nfour\nfive\na b\nc\nsix\n");
    }
}
