//! Getting a mail's HTML ready for the text converter, which must never see anything it can
//! choke on. The converter used to read the mail's own style sheet: a few bytes of CSS could
//! keep it busy forever, some rules made it panic, and a table cell that spans rows could too.
//!
//! So Rustle works out here what the mail's styles hide, with a limit on the work, and takes
//! that out of the page. The converter gets a page without styles, without cells that span,
//! without bold in bold in bold or a quote in a quote a hundred deep and without addresses of
//! many kilobytes.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use html5ever::tendril::StrTendril;
use html5ever::{Attribute, QualName};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom};

use super::super::text::MAX_LINES;

/// More CSS than this in one HTML part is not read.
const MAX_CSS: usize = 512 * 1024;
/// More hiding rules than this are not kept.
const MAX_RULES: usize = 5_000;
/// Checks of a rule against an element. Past this the mail's style sheet no longer counts.
const MAX_WORK: usize = 2_000_000;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Space {
    Normal,
    Pre,
    PreWrap,
}

/// What a block of declarations does that the text view cares about.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Effect {
    hide: bool,
    space: Option<Space>,
}

/// `display:none`, or no height with the overflow cut off: the two ways the converter knew.
fn effect_of(declarations: &str) -> Effect {
    let (mut none, mut flat, mut clipped, mut space) = (false, false, false, None);
    for declaration in split_top(declarations, b';') {
        let Some((name, value)) = declaration.split_once(':') else { continue };
        let value = value.to_ascii_lowercase();
        let mut words = value.split('!');
        let value = words.next().unwrap_or_default().trim();
        // Only `!important` may follow a value: a browser drops the line for anything else.
        if words.next().is_some_and(|word| word.trim() != "important") || words.next().is_some() {
            continue;
        }
        match name.trim().to_ascii_lowercase().as_str() {
            "display" => none |= value == "none",
            "height" | "max-height" => flat |= is_zero(value),
            "overflow" | "overflow-y" => clipped |= value == "hidden",
            "white-space" => {
                space = Some(match value {
                    "pre" => Space::Pre,
                    "pre-wrap" => Space::PreWrap,
                    _ => Space::Normal,
                });
            }
            _ => {}
        }
    }
    Effect { hide: none || flat && clipped, space }
}

/// Zero as a plain number or a fixed length. Not `0%`: a share of a height nobody set
/// is no height limit at all.
fn is_zero(length: &str) -> bool {
    let unit = length.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | '+' | '-'));
    let number = &length[..length.len() - unit.len()];
    matches!(unit, "" | "in" | "cm" | "mm" | "pt" | "pc" | "px" | "em" | "ex")
        && number.parse::<f64>().is_ok_and(|n| n == 0.0)
}

/// Where a string or an escaped character that starts at `at` ends, or `at` when
/// neither starts there. What sits in those never divides or ends anything.
fn past_quiet(bytes: &[u8], at: usize) -> usize {
    match bytes.get(at) {
        Some(&quote @ (b'"' | b'\'')) => {
            let mut end = at + 1;
            while end < bytes.len() && bytes[end] != quote && bytes[end] != b'\n' {
                end += if bytes[end] == b'\\' { 2 } else { 1 };
            }
            (end + 1).min(bytes.len())
        }
        Some(b'\\') => (at + 2).min(bytes.len()),
        _ => at,
    }
}

/// The pieces of `text` between dividers. A divider inside a string, an escape or
/// brackets does not count, as in a browser.
fn split_top(text: &str, divider: u8) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut pieces = Vec::new();
    let (mut start, mut at, mut depth) = (0, 0, 0usize);
    while at < bytes.len() {
        let next = past_quiet(bytes, at);
        if next > at {
            at = next;
            continue;
        }
        match bytes[at] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            byte if byte == divider && depth == 0 => {
                pieces.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
        at += 1;
    }
    pieces.push(&text[start.min(text.len())..]);
    pieces
}

/// One element of a selector: `td.price#total[data-x=1]`.
#[derive(Debug, Default, PartialEq, Eq)]
struct Compound {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attributes: Vec<(String, Option<String>)>,
    /// How long it is as written: a check of it costs by its length.
    written: usize,
}

/// What a selector can ask of one element in the page.
struct Keys {
    tag: String,
    id: Option<String>,
    classes: HashSet<String>,
    attributes: usize,
    node: Handle,
}

impl Keys {
    fn of(node: &Handle) -> Option<Self> {
        let NodeData::Element { name, attrs, .. } = &node.data else { return None };
        let attrs = attrs.borrow();
        let value = |wanted: &str| attrs.iter().find(|a| &*a.name.local == wanted).map(|a| a.value.to_string());
        Some(Self {
            tag: str::to_ascii_lowercase(&name.local),
            id: value("id"),
            classes: value("class").map(|c| c.split_whitespace().map(str::to_string).collect()).unwrap_or_default(),
            attributes: attrs.len(),
            node: node.clone(),
        })
    }
}

impl Compound {
    /// What one check against this element may cost. An ordinary selector counts as one.
    fn cost(&self, keys: &Keys) -> usize {
        1 + self.written / 16 + self.attributes.len() * keys.attributes / 8
    }

    fn fits(&self, keys: &Keys) -> bool {
        self.tag.as_ref().is_none_or(|tag| *tag == keys.tag)
            && self.id.as_ref().is_none_or(|id| keys.id.as_ref() == Some(id))
            && self.classes.iter().all(|class| keys.classes.contains(class))
            && (self.attributes.is_empty() || self.attributes_fit(&keys.node))
    }

    fn attributes_fit(&self, node: &Handle) -> bool {
        let NodeData::Element { attrs, .. } = &node.data else { return false };
        let attrs = attrs.borrow();
        self.attributes.iter().all(|(name, wanted)| {
            attrs
                .iter()
                .find(|a| str::eq_ignore_ascii_case(&a.name.local, name))
                .is_some_and(|a| wanted.as_ref().is_none_or(|w| **w == *a.value))
        })
    }
}

/// A hiding rule: the element it is about, and what must stand above it, nearest first.
/// `true` means "directly above" (`a > b`), `false` "somewhere above" (`a b`).
struct Rule {
    target: Compound,
    above: Vec<(bool, Compound)>,
    effect: Effect,
}

fn name_end(text: &str) -> usize {
    text.find(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_'))).unwrap_or(text.len())
}

/// A name cannot start with a digit, or with one `-` and then a digit: a browser drops
/// the whole rule for `.1col`.
fn is_name(name: &str) -> bool {
    let start = name.strip_prefix('-').unwrap_or(name).chars().next();
    name_end(name) == name.len() && start.is_some_and(|c| c.is_alphabetic() || matches!(c, '_' | '-'))
}

/// The value of an attribute test: a name, or a string in quotes without escapes.
fn attribute_value(text: &str) -> Option<String> {
    let text = text.trim();
    for quote in ['"', '\''] {
        if let Some(inside) = text.strip_prefix(quote).and_then(|rest| rest.strip_suffix(quote)) {
            return (!inside.contains([quote, '\\', '\n'])).then(|| inside.to_string());
        }
    }
    is_name(text).then(|| text.to_string())
}

/// Tags, classes, ids and plain attribute tests, joined by a space or `>`. Anything else
/// (`:hover`, `+`, `~`, `:nth-child`) is a selector this view does not follow: `None`.
fn selector(text: &str) -> Option<(Compound, Vec<(bool, Compound)>)> {
    let mut parts: Vec<(bool, Compound)> = Vec::new();
    let mut rest = text.trim();
    let mut direct = false;
    while !rest.is_empty() {
        let mut compound = Compound::default();
        let start = rest.len();
        loop {
            let first = rest.chars().next();
            match first {
                Some('*') if rest.len() == start => rest = &rest[1..],
                Some(c) if rest.len() == start && (c.is_alphabetic() || c == '_') => {
                    let end = name_end(rest);
                    compound.tag = Some(rest[..end].to_ascii_lowercase());
                    rest = &rest[end..];
                }
                Some(c @ ('.' | '#')) => {
                    let end = name_end(&rest[1..]);
                    if !is_name(&rest[1..=end]) {
                        return None;
                    }
                    let name = rest[1..=end].to_string();
                    match c {
                        '.' => compound.classes.push(name),
                        _ => compound.id = Some(name),
                    }
                    rest = &rest[1 + end..];
                }
                Some('[') => {
                    let (inside, after) = rest[1..].split_once(']')?;
                    let (name, value) = match inside.split_once('=') {
                        Some((name, value)) => (name, Some(attribute_value(value)?)),
                        None => (inside, None),
                    };
                    let name = name.trim();
                    if !is_name(name) {
                        return None;
                    }
                    compound.attributes.push((name.to_ascii_lowercase(), value));
                    rest = after;
                }
                _ => break,
            }
        }
        if rest.len() == start {
            return None;
        }
        compound.written = start - rest.len();
        parts.push((direct, compound));
        let after = rest.trim_start();
        direct = after.starts_with('>');
        let after = after.strip_prefix('>').unwrap_or(after).trim_start();
        // Two elements need something between them, and a `>` needs an element after it.
        if after.len() == rest.len() && !after.is_empty() || direct && after.is_empty() {
            return None;
        }
        rest = after;
    }
    // Each part carries how it hangs under the part before it. Turn that around: the last
    // part is the element itself, and the parts before it say what stands above.
    let mut above = Vec::new();
    let (mut link, target) = parts.pop()?;
    while let Some((next_link, compound)) = parts.pop() {
        above.push((link, compound));
        link = next_link;
    }
    Some((target, above))
}

#[derive(Default)]
struct Rules {
    rules: Vec<Rule>,
    by_id: HashMap<String, Vec<usize>>,
    by_class: HashMap<String, Vec<usize>>,
    by_tag: HashMap<String, Vec<usize>>,
    any: Vec<usize>,
    work: usize,
}

impl Rules {
    /// The rules at the top level of a style sheet that hide or keep line breaks. Rules
    /// inside `@media` and the like are skipped, as the converter did.
    fn read(&mut self, css: &str) {
        let css = without_comments(css).replace("<!--", " ").replace("-->", " ");
        let bytes = css.as_bytes();
        // The brackets that are open. Only the bracket that fits closes one, so a `}`
        // inside `(` or `[` ends no rule, and a stray one becomes part of the next rule's
        // selector (which then no longer reads, as in a browser).
        let mut open: Vec<u8> = Vec::new();
        let (mut start, mut block, mut at) = (0usize, 0usize, 0usize);
        // Whether what is being read starts with an `@`. `None` as long as it is only white space.
        let mut at_rule: Option<bool> = None;
        while at < bytes.len() {
            if at_rule.is_none() && !bytes[at].is_ascii_whitespace() {
                at_rule = Some(bytes[at] == b'@');
            }
            let next = past_quiet(bytes, at);
            if next > at {
                at = next;
                continue;
            }
            match bytes[at] {
                byte @ (b'{' | b'(' | b'[') => {
                    if open.is_empty() && byte == b'{' {
                        block = at + 1;
                    }
                    open.push(byte);
                }
                byte @ (b'}' | b')' | b']') if open.last() == Some(&opener(byte)) => {
                    open.pop();
                    if byte == b'}' && open.is_empty() {
                        if let (Some(prelude), Some(body)) = (css.get(start..block - 1), css.get(block..at)) {
                            self.add(prelude, body);
                        }
                        (start, at_rule) = (at + 1, None);
                    }
                }
                // `@import ...;` ends at its `;`. In front of a rule a `;` is part of its selector.
                b';' if open.is_empty() && at_rule == Some(true) => (start, at_rule) = (at + 1, None),
                _ => {}
            }
            at += 1;
        }
    }

    fn add(&mut self, prelude: &str, declarations: &str) {
        let prelude = prelude.trim();
        // A rule inside a rule is read differently from browser to browser: left out.
        if prelude.starts_with('@') || declarations.contains('{') {
            return;
        }
        let effect = effect_of(declarations);
        if effect == Effect::default() {
            return;
        }
        // One selector that does not read drops the whole rule, as an unknown one does in
        // a browser: better to show a line too many than to hide one a browser shows.
        let Some(selectors) = split_top(prelude, b',').into_iter().map(selector).collect::<Option<Vec<_>>>() else {
            return;
        };
        for (target, above) in selectors {
            if self.rules.len() >= MAX_RULES {
                return;
            }
            let index = self.rules.len();
            match (&target.id, target.classes.first(), &target.tag) {
                (Some(id), _, _) => self.by_id.entry(id.clone()).or_default().push(index),
                (None, Some(class), _) => self.by_class.entry(class.clone()).or_default().push(index),
                (None, None, Some(tag)) => self.by_tag.entry(tag.clone()).or_default().push(index),
                (None, None, None) => self.any.push(index),
            }
            self.rules.push(Rule { target, above, effect });
        }
    }

    /// What the style sheet does to this element, given the elements above it (the page first).
    fn effect_on(&mut self, keys: &Keys, path: &[Keys]) -> Effect {
        let mut effect = Effect::default();
        if self.rules.is_empty() || self.work > MAX_WORK {
            return effect;
        }
        let nothing = Vec::new();
        let mut candidates: Vec<usize> = self.any.clone();
        candidates.extend(self.by_tag.get(&keys.tag).unwrap_or(&nothing));
        candidates.extend(keys.id.as_ref().and_then(|id| self.by_id.get(id)).unwrap_or(&nothing));
        for class in &keys.classes {
            candidates.extend(self.by_class.get(class).unwrap_or(&nothing));
        }
        // In the order of the sheet: for line breaks the last rule that fits wins.
        candidates.sort_unstable();
        candidates.dedup();
        for index in candidates {
            let rule = &self.rules[index];
            self.work += rule.target.cost(keys);
            if self.work > MAX_WORK {
                tracing::warn!("too many style rules against too many elements: the rest of the sheet is ignored");
                break;
            }
            let (fits, work) = fits(rule, keys, path);
            self.work += work;
            if fits {
                effect.hide |= rule.effect.hide;
                effect.space = rule.effect.space.or(effect.space);
            }
        }
        effect
    }
}

/// Whether the rule fits the element, and how many checks that took. Every step up the
/// selector keeps all places in `path` where the selector so far can end, so nothing is
/// tried twice: the work is at most the parts of the selector times the depth of the page.
fn fits(rule: &Rule, keys: &Keys, path: &[Keys]) -> (bool, usize) {
    if !rule.target.fits(keys) {
        return (false, 0);
    }
    let mut work = 0;
    // `ends[i]` says the selector so far can end at `path[i]`; `path.len()` is the element.
    let mut ends = vec![false; path.len() + 1];
    ends[path.len()] = true;
    let mut highest = path.len();
    for (direct, compound) in &rule.above {
        let mut next = vec![false; path.len() + 1];
        let mut found = None;
        for at in 0..highest {
            let placed = if *direct { ends[at + 1] } else { true };
            if placed {
                work += compound.cost(&path[at]);
                if compound.fits(&path[at]) {
                    next[at] = true;
                    found = Some(at);
                }
            }
        }
        work += highest / 16;
        let Some(top) = found else { return (false, work) };
        (ends, highest) = (next, top);
    }
    (true, work)
}

/// The style text without its comments. A `/*` inside a string is not a comment.
fn without_comments(css: &str) -> String {
    let css = css.get(..floor_boundary(css, MAX_CSS)).unwrap_or(css);
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let (mut at, mut kept) = (0, 0);
    while at < bytes.len() {
        let next = past_quiet(bytes, at);
        if next > at {
            at = next;
        } else if bytes[at] == b'/' && bytes.get(at + 1) == Some(&b'*') {
            out.push_str(css.get(kept..at).unwrap_or_default());
            out.push(' ');
            at = css.get(at + 2..).and_then(|rest| rest.find("*/")).map_or(bytes.len(), |end| at + 2 + end + 2);
            kept = at;
        } else {
            at += 1;
        }
    }
    out.push_str(css.get(kept..).unwrap_or_default());
    out
}

fn opener(closer: u8) -> u8 {
    match closer {
        b'}' => b'{',
        b')' => b'(',
        _ => b'[',
    }
}

fn floor_boundary(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// A sheet for paper or for a phone (`<style media="print">`) says nothing about this view.
fn is_for_a_screen(style: &Handle) -> bool {
    let NodeData::Element { attrs, .. } = &style.data else { return false };
    let attrs = attrs.borrow();
    attrs.iter().find(|a| &*a.name.local == "media").is_none_or(|a| crate::original::matches_media(&a.value, "screen"))
}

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

/// Take out what the mail's styles hide and what the converter cannot take.
pub(super) fn for_text(dom: &RcDom) -> Prepared {
    let mut walk = Walk { rules: Rules::default(), link_bytes: 0, links_off: false, kept: 0, breaks: 0, cut: false };
    let mut todo = vec![dom.document.clone()];
    let mut css = 0;
    while let Some(node) = todo.pop() {
        if tag_of(&node) == Some("style") && css < MAX_CSS && is_for_a_screen(&node) {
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
            walk.rules.read(&text);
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
    Prepared { size: walk.kept, cut: walk.cut }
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
            .map(|a| effect_of(&without_comments(&a.value)))
            .unwrap_or_default();
        let mut effect = inline;
        if !effect.hide
            && let Some(keys) = Keys::of(child)
        {
            let sheet = self.rules.effect_on(&keys, path);
            effect = Effect { hide: sheet.hide, space: inline.space.or(sheet.space) };
        }
        if effect.hide {
            return Fate::Drop;
        }
        if is_mark(tag) && marks > MAX_MARKS {
            return Fate::Unwrap;
        }
        let mut attrs = attrs.borrow_mut();
        attrs.retain(|a| !matches!(&*a.name.local, "style" | "rowspan" | "colspan" | WHITE_SPACE));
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
        for_text(&dom);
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
        for_text(&dom);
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
    fn selectors_read_as_written() {
        let read = |text: &str| {
            selector(text)
                .map(|(target, above)| (target.tag, above.len(), above.iter().map(|(d, _)| *d).collect::<Vec<_>>()))
        };
        assert_eq!(read("TD"), Some((Some("td".into()), 0, vec![])));
        assert_eq!(read("div p > b"), Some((Some("b".into()), 2, vec![true, false])));
        assert_eq!(read("div>p b"), Some((Some("b".into()), 2, vec![false, true])));
        assert_eq!(read("*.x"), Some((None, 0, vec![])));
        for bad in ["", ">", "a >", "> a", "a > > b", "a:hover", "a + b", "a ~ b", ".", "#", "[", "[=x]", "a\\62 "] {
            assert!(selector(bad).is_none(), "{bad}");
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
        let kept = for_text(&dom).size;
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
