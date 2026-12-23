//! What a mail's style sheet hides or keeps the line breaks of: the sheet is read into
//! rules with simple selectors, and each element is checked against them within a budget.

use std::collections::{HashMap, HashSet};

use markup5ever_rcdom::{Handle, NodeData};

/// More CSS than this in one HTML part is not read.
pub(super) const MAX_CSS: usize = 512 * 1024;
/// More hiding rules than this are not kept.
const MAX_RULES: usize = 5_000;
/// Checks of a rule against an element. Past this the mail's style sheet no longer counts.
const MAX_WORK: usize = 2_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Space {
    Normal,
    Pre,
    PreWrap,
}

/// What a block of declarations does that the text view cares about.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Effect {
    pub(super) hide: bool,
    pub(super) space: Option<Space>,
}

/// `display:none`, or no height with the overflow cut off: the two ways the converter knew.
pub(super) fn effect_of(declarations: &str) -> Effect {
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
pub(super) struct Keys {
    tag: String,
    id: Option<String>,
    classes: HashSet<String>,
    attributes: usize,
    node: Handle,
}

impl Keys {
    pub(super) fn of(node: &Handle) -> Option<Self> {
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
pub(super) struct Rules {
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
    pub(super) fn read(&mut self, css: &str) {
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
    pub(super) fn effect_on(&mut self, keys: &Keys, path: &[Keys]) -> Effect {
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
pub(super) fn without_comments(css: &str) -> String {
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
pub(super) fn is_for_a_screen(style: &Handle) -> bool {
    let NodeData::Element { attrs, .. } = &style.data else { return false };
    let attrs = attrs.borrow();
    attrs.iter().find(|a| &*a.name.local == "media").is_none_or(|a| crate::original::matches_media(&a.value, "screen"))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
