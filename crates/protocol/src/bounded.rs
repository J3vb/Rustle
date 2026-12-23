//! Reading a mail's HTML with limits, so no mail can make Rustle hang, run out of memory or
//! crash. The HTML reader slows down badly on thousands of nested elements, and a few small
//! tags can ask it for millions of copies. So the reading stops when the page gets too deep,
//! too large or takes too long: what was read up to there is kept, the rest is left out.
//!
//! Every place that reads mail HTML goes through here. [`tame`] runs once per HTML part and
//! hands the later steps HTML that is quick to read again.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::serialize::{SerializeOpts, serialize};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tokenizer::TokenizerOpts;
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{Attribute, ParseOpts, QualName, parse_document};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom, SerializableHandle};

/// Elements inside elements. Long mail threads with a quote in a quote reach a few hundred.
pub(crate) const MAX_DEPTH: usize = 512;
/// Elements and comments in one HTML part.
pub(crate) const MAX_NODES: usize = 500_000;
/// More attributes than this on one element are dropped.
pub(crate) const MAX_ATTRIBUTES: usize = 64;
/// A second `<html>` or `<body>` tag adds its attributes to the first. This many may.
const MAX_ATTRIBUTE_MERGES: usize = 16;
/// The reader copies an open `<a href>` or `<font>` into every paragraph that follows. The
/// attribute text of all elements together may be this many times the mail, plus some room.
const ATTRIBUTE_BYTES_FACTOR: usize = 4;
const ATTRIBUTE_BYTES_ROOM: usize = 1024 * 1024;
/// The reader gets the HTML in pieces of this size, and the limits are checked after each.
const PIECE: usize = 2048;
/// How long reading one HTML part may take. [`tame`] is stricter than the steps after it, so
/// what passed there is not cut later on a slower moment.
const TAME_TIME: Duration = Duration::from_secs(1);
const READ_TIME: Duration = Duration::from_secs(5);

/// Shown at the end of a mail that was cut short.
pub(crate) const CUT_NOTE: &str =
    "[Rustle left out the rest of this mail: it is too large or too deeply nested to show safely.]";

/// A node of the tree the reader builds, as far as the limits need to see it.
pub(crate) trait TreeNode: Clone {
    fn up(&self) -> Option<Self>;
    fn same(&self, other: &Self) -> bool;
    /// The top of a page, or of the inside of a `<template>`.
    fn is_root(&self) -> bool;
}

impl TreeNode for Handle {
    fn up(&self) -> Option<Self> {
        let weak = self.parent.take();
        let parent = weak.as_ref().and_then(std::rc::Weak::upgrade);
        self.parent.set(weak);
        parent
    }

    fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(self, other)
    }

    fn is_root(&self) -> bool {
        matches!(self.data, NodeData::Document)
    }
}

/// The depth of the two nodes last asked about: a parent and the child put under it.
type Known<H> = [Option<(H, usize)>; 2];

/// Why the reading stopped early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cut {
    Depth,
    Nodes,
    Copies,
    Time,
}

#[derive(Default)]
struct Counters {
    nodes: Cell<usize>,
    attribute_bytes: Cell<usize>,
    attribute_limit: Cell<usize>,
    merges: Cell<usize>,
    /// Attributes were dropped from an element that had too many.
    trimmed: Cell<bool>,
    cut: Cell<Option<Cut>>,
}

/// Passes everything on to the real tree builder until a limit is reached. From then on
/// nothing is added or moved, so the tree stays as it was at that moment.
struct Limited<S: TreeSink> {
    inner: S,
    counters: Rc<Counters>,
    /// A node and how deep it is: the last parent and the last child that were added to.
    /// Forgotten as soon as anything moves.
    known: RefCell<Known<S::Handle>>,
    /// Elements that were not put inside a `<template>`. The reader still works on what is
    /// in them, and a tree that is let go takes itself apart: then the reader trips over it.
    left_out: RefCell<Vec<S::Handle>>,
}

impl<S: TreeSink> Limited<S>
where
    S::Handle: TreeNode,
{
    fn stopped(&self) -> bool {
        self.counters.cut.get().is_some()
    }

    fn forget(&self) {
        *self.known.borrow_mut() = [None, None];
    }

    /// How many steps up to the page, or `None` inside a `<template>` (a browser never
    /// shows what is in there, so nothing is put there).
    fn depth_of(&self, node: &S::Handle) -> Option<usize> {
        if let Some((_, depth)) = self.known.borrow().iter().flatten().find(|(known, _)| known.same(node)) {
            return Some(*depth);
        }
        let document = self.inner.get_document();
        let (mut at, mut depth) = (node.clone(), 0usize);
        while let Some(parent) = at.up() {
            depth += 1;
            if depth > MAX_DEPTH {
                return Some(depth);
            }
            at = parent;
        }
        (at.same(&document) || !at.is_root()).then_some(depth)
    }

    /// Whether `child` may be added under `parent`. Counts it and checks the limits.
    fn admit(&self, parent: &S::Handle, child: &NodeOrText<S::Handle>) -> bool {
        if self.stopped() {
            return false;
        }
        let depth = self.depth_of(parent);
        if depth.is_some_and(|depth| depth >= MAX_DEPTH) {
            self.counters.cut.set(Some(Cut::Depth));
            return false;
        }
        if let NodeOrText::AppendNode(node) = child {
            if node.up().is_some() {
                return false;
            }
            let nodes = self.counters.nodes.get() + 1;
            self.counters.nodes.set(nodes);
            if nodes > MAX_NODES {
                self.counters.cut.set(Some(Cut::Nodes));
                return false;
            }
            let Some(depth) = depth else {
                self.left_out.borrow_mut().push(node.clone());
                return false;
            };
            *self.known.borrow_mut() = [Some((parent.clone(), depth)), Some((node.clone(), depth + 1))];
        }
        depth.is_some()
    }
}

impl<S: TreeSink> TreeSink for Limited<S>
where
    S::Handle: TreeNode,
{
    type Handle = S::Handle;
    type Output = S::Output;
    type ElemName<'a>
        = S::ElemName<'a>
    where
        Self: 'a;

    fn finish(self) -> Self::Output {
        self.inner.finish()
    }

    fn parse_error(&self, msg: Cow<'static, str>) {
        self.inner.parse_error(msg);
    }

    fn get_document(&self) -> Self::Handle {
        self.inner.get_document()
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        self.inner.elem_name(target)
    }

    fn create_element(&self, name: QualName, mut attrs: Vec<Attribute>, flags: ElementFlags) -> Self::Handle {
        if attrs.len() > MAX_ATTRIBUTES {
            attrs.truncate(MAX_ATTRIBUTES);
            self.counters.trimmed.set(true);
        }
        let bytes = attrs.iter().map(|a| a.value.len()).sum::<usize>();
        let total = self.counters.attribute_bytes.get().saturating_add(bytes);
        self.counters.attribute_bytes.set(total);
        if total > self.counters.attribute_limit.get() && !self.stopped() {
            self.counters.cut.set(Some(Cut::Copies));
        }
        if self.stopped() {
            attrs.clear();
        }
        self.inner.create_element(name, attrs, flags)
    }

    fn create_comment(&self, text: StrTendril) -> Self::Handle {
        self.inner.create_comment(text)
    }

    fn create_pi(&self, target: StrTendril, data: StrTendril) -> Self::Handle {
        self.inner.create_pi(target, data)
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        if self.admit(parent, &child) {
            self.inner.append(parent, child);
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        if element.up().is_some() {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(&self, name: StrTendril, public_id: StrTendril, system_id: StrTendril) {
        if !self.stopped() {
            self.inner.append_doctype_to_document(name, public_id, system_id);
        }
    }

    fn mark_script_already_started(&self, node: &Self::Handle) {
        self.inner.mark_script_already_started(node);
    }

    fn pop(&self, node: &Self::Handle) {
        self.inner.pop(node);
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        self.inner.get_template_contents(target)
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        self.inner.same_node(x, y)
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.inner.set_quirks_mode(mode);
    }

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        let Some(parent) = sibling.up() else { return };
        if self.admit(&parent, &new_node) {
            self.forget();
            self.inner.append_before_sibling(sibling, new_node);
        }
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, mut attrs: Vec<Attribute>) {
        let merges = self.counters.merges.get() + 1;
        self.counters.merges.set(merges);
        if merges > MAX_ATTRIBUTE_MERGES || attrs.len() > MAX_ATTRIBUTES {
            self.counters.trimmed.set(true);
        }
        if merges <= MAX_ATTRIBUTE_MERGES && !self.stopped() {
            attrs.truncate(MAX_ATTRIBUTES);
            self.inner.add_attrs_if_missing(target, attrs);
        }
    }

    fn associate_with_form(
        &self,
        target: &Self::Handle,
        form: &Self::Handle,
        nodes: (&Self::Handle, Option<&Self::Handle>),
    ) {
        self.inner.associate_with_form(target, form, nodes);
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        if !self.stopped() {
            self.forget();
            self.inner.remove_from_parent(target);
        }
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        if !self.stopped() {
            self.forget();
            self.inner.reparent_children(node, new_parent);
        }
    }

    fn is_mathml_annotation_xml_integration_point(&self, handle: &Self::Handle) -> bool {
        self.inner.is_mathml_annotation_xml_integration_point(handle)
    }

    fn set_current_line(&self, line_number: u64) {
        self.inner.set_current_line(line_number);
    }

    fn allow_declarative_shadow_roots(&self, intended_parent: &Self::Handle) -> bool {
        self.inner.allow_declarative_shadow_roots(intended_parent)
    }

    fn attach_declarative_shadow(&self, location: &Self::Handle, template: &Self::Handle, attrs: &[Attribute]) -> bool {
        !self.stopped() && self.inner.attach_declarative_shadow(location, template, attrs)
    }

    fn maybe_clone_an_option_into_selectedcontent(&self, option: &Self::Handle) {
        if !self.stopped() {
            self.inner.maybe_clone_an_option_into_selectedcontent(option);
        }
    }
}

/// What the limits did to one reading.
#[derive(Debug, Clone, Copy, Default)]
struct Outcome {
    /// Why the reading stopped early, if it did.
    cut: Option<Cut>,
    /// Attributes were dropped, and nothing else.
    trimmed: bool,
}

/// Read `html` into the tree of `sink`, and what the limits did.
fn read_into<S>(sink: S, html: &str, time: Duration) -> (S::Output, Outcome)
where
    S: TreeSink,
    S::Handle: TreeNode,
{
    let counters = Rc::new(Counters::default());
    counters
        .attribute_limit
        .set(html.len().saturating_mul(ATTRIBUTE_BYTES_FACTOR).saturating_add(ATTRIBUTE_BYTES_ROOM));
    // The reader takes the mark for the start of a file (U+FEFF) off every piece it is given.
    // Newsletters use it as an invisible space, so only the first one of the mail goes.
    let html = html.strip_prefix('\u{FEFF}').unwrap_or(html);
    let opts = ParseOpts {
        tokenizer: TokenizerOpts { discard_bom: false, ..Default::default() },
        tree_builder: TreeBuilderOpts { scripting_enabled: false, ..Default::default() },
    };
    let limited = Limited {
        inner: sink,
        counters: counters.clone(),
        known: RefCell::new([None, None]),
        left_out: RefCell::default(),
    };
    let mut parser = parse_document(limited, opts);
    let started = Instant::now();
    let mut rest = html;
    while !rest.is_empty() && counters.cut.get().is_none() {
        let mut end = rest.len().min(PIECE);
        while !rest.is_char_boundary(end) {
            end += 1;
        }
        let (piece, tail) = rest.split_at(end);
        parser.process(StrTendril::from_slice(piece));
        rest = tail;
        if started.elapsed() > time && !rest.is_empty() && counters.cut.get().is_none() {
            counters.cut.set(Some(Cut::Time));
        }
    }
    let cut = counters.cut.get();
    if let Some(why) = cut {
        tracing::warn!(?why, bytes = html.len(), read = html.len() - rest.len(), "mail HTML cut short");
    }
    (parser.finish(), Outcome { cut, trimmed: counters.trimmed.get() })
}

/// The tree of a mail's HTML, within the limits.
pub(crate) fn dom(html: &str) -> RcDom {
    read_into(RcDom::default(), html, READ_TIME).0
}

/// A copy of the tree for the text converter, which brings a tree type of its own. Node by
/// node: written out as HTML and read again, a prepared page can come out in another shape.
pub(crate) fn tree_for_text(dom: &RcDom) -> html2text::RcDom {
    let copy = html2text::RcDom::default();
    let mut todo = vec![(dom.document.clone(), copy.get_document())];
    while let Some((from, to)) = todo.pop() {
        for (at, child) in from.children.borrow().iter().enumerate() {
            match &child.data {
                NodeData::Element { name, attrs, .. } => {
                    let attrs = attrs.borrow().clone();
                    let element = copy.create_element(name.clone(), attrs, ElementFlags::default());
                    copy.append(&to, NodeOrText::AppendNode(element.clone()));
                    todo.push((child.clone(), element));
                }
                NodeData::Text { contents } => {
                    let mut text = contents.borrow().clone();
                    // A browser drops one line break right after `<pre>`, which the first
                    // reading did. The text view has always dropped a second one too.
                    if at == 0 && is_html_pre(&from) && text.starts_with('\n') {
                        text.pop_front(1);
                    }
                    // Text next to text becomes one piece, as the reader makes it.
                    if !text.is_empty() {
                        copy.append(&to, NodeOrText::AppendText(text));
                    }
                }
                _ => {}
            }
        }
    }
    copy
}

fn is_html_pre(node: &Handle) -> bool {
    matches!(&node.data, NodeData::Element { name, .. } if matches!(&*name.local, "pre" | "textarea" | "listing"))
}

/// A tree back as HTML text.
pub(crate) fn html_of(dom: &RcDom) -> Option<String> {
    let mut out = Vec::new();
    let document: SerializableHandle = dom.document.clone().into();
    let opts = SerializeOpts { scripting_enabled: false, ..Default::default() };
    serialize(&mut out, &document, opts).ok()?;
    String::from_utf8(out).ok()
}

/// The same HTML when it is within the limits. Otherwise the part of it that is, written out
/// again, with [`CUT_NOTE`] at the end when something was left out.
pub(crate) fn tame(html: &str) -> Cow<'_, str> {
    let (dom, outcome) = read_into(RcDom::default(), html, TAME_TIME);
    let Some(why) = outcome.cut else {
        // A tag with thousands of attributes is slow to read every time, so it is written out without them.
        return match outcome.trimmed {
            true => html_of(&dom).map_or(Cow::Borrowed(""), Cow::Owned),
            false => Cow::Borrowed(html),
        };
    };
    let mut at = dom.document.clone();
    for name in ["html", "body"] {
        let next = at.children.borrow().iter().rev().find(|c| is_element(c, name)).cloned();
        match next {
            Some(next) => at = next,
            None => break,
        }
    }
    let note = Node::new(NodeData::Element {
        name: QualName::new(None, html5ever::ns!(html), html5ever::local_name!("p")),
        attrs: RefCell::new(Vec::new()),
        template_contents: RefCell::new(None),
        mathml_annotation_xml_integration_point: false,
    });
    let text = Node::new(NodeData::Text { contents: RefCell::new(CUT_NOTE.into()) });
    text.parent.set(Some(Rc::downgrade(&note)));
    note.children.borrow_mut().push(text);
    note.parent.set(Some(Rc::downgrade(&at)));
    at.children.borrow_mut().push(note);
    tracing::info!(?why, "mail HTML written out again within the limits");
    Cow::Owned(html_of(&dom).unwrap_or_default())
}

fn is_element(node: &Handle, wanted: &str) -> bool {
    matches!(&node.data, NodeData::Element { name, .. } if &*name.local == wanted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn depth_of_tree(dom: &RcDom) -> usize {
        let mut deepest = 0;
        let mut todo = vec![(dom.document.clone(), 0usize)];
        while let Some((node, depth)) = todo.pop() {
            deepest = deepest.max(depth);
            todo.extend(node.children.borrow().iter().cloned().map(|c| (c, depth + 1)));
        }
        deepest
    }

    fn count(dom: &RcDom) -> usize {
        let mut nodes = 0;
        let mut todo = vec![dom.document.clone()];
        while let Some(node) = todo.pop() {
            nodes += 1;
            todo.extend(node.children.borrow().iter().cloned());
        }
        nodes
    }

    fn unlimited(html: &str) -> String {
        let opts = ParseOpts {
            tree_builder: TreeBuilderOpts { scripting_enabled: false, ..Default::default() },
            ..Default::default()
        };
        let dom = parse_document(RcDom::default(), opts).from_utf8().read_from(&mut html.as_bytes()).unwrap();
        html_of(&dom).unwrap()
    }

    #[test]
    fn an_ordinary_mail_reads_the_same_as_without_limits() {
        // Long enough for many pieces, with the things that can straddle a piece boundary:
        // entities, line ends, tags, comments, text in other scripts, misnested formatting.
        let mut html = String::from(
            "<!DOCTYPE html><html lang=nl><head><title>T&amp;T</title><style>p{color:red}</style></head><body>",
        );
        for i in 0..400 {
            html.push_str(&format!(
                "<p class=\"a{i}\">Caf\u{e9} &euro;{i} &nbsp;&lt;ok&gt;\r\n<b>vet <i>schuin</b> nog</i> \u{65e5}\u{672c}\u{8a9e} \u{1f600}<!-- nota {i} -->\
                 <table><tr><td>1<td>Soep</table><a href=\"https://example.org/?a={i}&amp;b=2\">link</a></p>\r\n"
            ));
        }
        html.push_str("<template><p>nooit getoond</p></template></body></html>");
        let limited = html_of(&dom(&html)).unwrap();
        // A browser never shows what is inside a template, and here it is not even kept.
        assert_eq!(limited, unlimited(&html).replace("<p>nooit getoond</p>", ""));
        assert!(matches!(tame(&html), Cow::Borrowed(_)));
    }

    #[test]
    fn deep_nesting_stops_at_the_limit_and_the_start_of_the_mail_is_kept() {
        for tag in ["div", "b", "span", "blockquote", "table><tr><td", "svg><g", "math><mrow"] {
            let html = format!("<p>Start</p>{}hidden far down", format!("<{tag}>").repeat(40_000));
            let started = Instant::now();
            let tree = dom(&html);
            assert!(started.elapsed() < Duration::from_secs(20), "{tag} took {:?}", started.elapsed());
            let depth = depth_of_tree(&tree);
            assert!(depth <= MAX_DEPTH * 2, "{tag}: {depth} deep");
            let tamed = tame(&html);
            assert!(tamed.contains("<p>Start</p>") && tamed.ends_with(&format!("<p>{CUT_NOTE}</p></body></html>")));
            assert!(tamed.len() < 64 * 1024, "{tag}: {} bytes", tamed.len());
            assert!(depth_of_tree(&dom(&tamed)) <= MAX_DEPTH * 2);
        }
    }

    #[test]
    fn closing_tags_cannot_push_a_deep_part_deeper_without_end() {
        // Each `</b>` wraps what is below it in one more element, with no new tag.
        let html = format!("<b>{}{}", "<div>".repeat(MAX_DEPTH - 20), "</b>".repeat(5_000));
        assert!(depth_of_tree(&dom(&html)) <= MAX_DEPTH * 2);
    }

    #[test]
    fn a_few_tags_cannot_ask_for_millions_of_copies() {
        // Every `<p>` gets a copy of each open `<b>`, and of the long address in the open link.
        let many =
            format!("<p>{}{}", (0..300).map(|i| format!("<b a{i}>")).collect::<String>(), "<p>x".repeat(300_000));
        let tree = dom(&many);
        // Text is not counted: there cannot be more of it than the mail holds.
        assert!(count(&tree) <= MAX_NODES + 10_000, "{} nodes", count(&tree));
        let long = format!("<p><a href=\"https://example.org/{}\">{}", "a".repeat(50_000), "<p>x".repeat(100_000));
        let tamed = tame(&long);
        assert!(
            tamed.len() < long.len() * (ATTRIBUTE_BYTES_FACTOR + 2) + 2 * ATTRIBUTE_BYTES_ROOM,
            "{} bytes",
            tamed.len()
        );
        assert!(tamed.contains(CUT_NOTE));
    }

    #[test]
    fn one_tag_with_a_hundred_thousand_attributes_does_not_take_minutes() {
        let html = format!("<p>Start</p><a {}>link</a>", (0..300_000).map(|i| format!("a{i} ")).collect::<String>());
        let started = Instant::now();
        let tamed = tame(&html);
        assert!(started.elapsed() < Duration::from_secs(15), "took {:?}", started.elapsed());
        assert!(tamed.contains("<p>Start</p>") && tamed.len() < 64 * 1024);
        // The same on `<body>`, where every repeat adds to the first.
        let html = format!("<p>Start</p>{}", (0..100_000).map(|i| format!("<body a{i}>")).collect::<String>());
        let started = Instant::now();
        let tree = dom(&html);
        assert!(started.elapsed() < Duration::from_secs(15), "took {:?}", started.elapsed());
        let mut todo = vec![tree.document.clone()];
        while let Some(node) = todo.pop() {
            if let NodeData::Element { attrs, .. } = &node.data {
                assert!(attrs.borrow().len() <= MAX_ATTRIBUTES * (MAX_ATTRIBUTE_MERGES + 1));
            }
            todo.extend(node.children.borrow().iter().cloned());
        }
    }

    #[test]
    fn misnested_tags_inside_a_template_do_not_crash() {
        let html = "<p>Start</p><template><a><address><form><h1><table><a></template><p>End</p>";
        assert!(html_of(&dom(html)).unwrap().contains("<p>Start</p>"));
        assert!(html2text_reads(html));
        // The same for a lot of other tag soup, the same soup on every run.
        let tags = [
            "a", "address", "b", "button", "caption", "div", "form", "h1", "i", "li", "nobr", "option", "p", "select",
            "svg", "table", "tbody", "td", "template", "tr",
        ];
        let mut seed = 0x2545_f491u32;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize % n
        };
        for _ in 0..20_000 {
            let mut html = String::from("<template>");
            for _ in 0..12 {
                let slash = if next(4) == 0 { "/" } else { "" };
                html.push_str(&format!("<{slash}{}>", tags[next(tags.len())]));
                if next(5) == 0 {
                    html.push('x');
                }
            }
            let read = std::panic::catch_unwind(|| (html_of(&dom(&html)).is_some(), html2text_reads(&html)));
            assert!(read.is_ok(), "{html}");
        }
    }

    fn html2text_reads(html: &str) -> bool {
        !tree_for_text(&dom(html)).document.children.borrow().is_empty()
    }

    #[test]
    fn nothing_is_put_inside_a_template() {
        let html = format!("<p>Start</p>{}<p>deep</p>", "<template>".repeat(50_000));
        let tree = dom(&html);
        let out = html_of(&tree).unwrap();
        assert!(
            out.contains("<p>Start</p><template></template>") && !out.contains("deep"),
            "{}",
            &out[..out.len().min(300)]
        );
    }
}
