//! What a mail's styles hide or keep the line breaks of. The sheet is read into rules with
//! simple selectors, and each element is checked against them within a budget. A browser
//! lets a stronger or later rule show again what another one hides, so those rules are read
//! too, also from the places this view does not follow (a media query for a wide window, a
//! selector it cannot read): there they can only show. Showing a line too many is harmless,
//! hiding one a browser shows loses mail text.

use std::collections::{HashMap, HashSet};

use markup5ever_rcdom::{Handle, NodeData};

/// More CSS than this in one HTML part is not read.
pub(super) const MAX_CSS: usize = 512 * 1024;
/// More rules than this are not kept.
const MAX_RULES: usize = 5_000;
/// `@media` in `@supports` and so on: blocks nested deeper than this are not read.
const MAX_BLOCKS: usize = 4;
/// Checks of a rule against an element. Past this the mail's style sheet no longer counts.
const MAX_WORK: usize = 2_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Space {
    Normal,
    Pre,
    PreWrap,
}

// The properties the text view looks at, each as a yes or no. A `false` always shows more.
/// `display: none`
const GONE: usize = 0;
/// `height` is zero.
const FLAT: usize = 1;
/// `max-height` is zero.
const FLAT_MAX: usize = 2;
/// `overflow: hidden`
const CLIPPED: usize = 3;
/// `min-height` is zero, so it does not keep a flat box open.
const NO_FLOOR: usize = 4;
/// `display` makes it a box whose height a browser minds, not a piece of a line or a table.
const BOXED: usize = 5;
/// No padding above, or below, which would keep a flat box open.
const FLUSH_TOP: usize = 6;
const FLUSH_BOTTOM: usize = 7;
const FLAGS: usize = 8;

/// What one block of declarations (a rule or a `style` attribute) says about them. Each
/// comes with whether it is `!important`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Said {
    flags: [Option<(bool, bool)>; FLAGS],
    space: Option<(bool, Space)>,
}

impl Said {
    /// Without what hides or keeps line breaks: all that is taken from a rule this view is
    /// not sure of.
    fn only_shows(self) -> Self {
        Self { flags: self.flags.map(|flag| flag.filter(|(_, yes)| !yes)), space: None }
    }

    /// The block alone takes its box away: no height and the overflow cut off.
    fn clips(&self) -> bool {
        let yes = |flag: usize| self.flags[flag].is_some_and(|(_, yes)| yes);
        yes(CLIPPED) && (yes(FLAT) || yes(FLAT_MAX))
    }
}

pub(super) fn said(declarations: &str) -> Said {
    let mut said = Said::default();
    for declaration in split_top(declarations, b';') {
        let Some((name, value)) = declaration.split_once(':') else { continue };
        let value = value.to_ascii_lowercase();
        let mut words = value.split('!');
        let value = words.next().unwrap_or_default().trim();
        // Only `!important` may follow a value: a browser drops the line for anything else.
        let flag = words.next().map(str::trim);
        if value.is_empty() || flag.is_some_and(|word| word != "important") || words.next().is_some() {
            continue;
        }
        let important = flag.is_some();
        // In one block the later line wins, unless only the earlier one is important.
        let beats = |old: Option<bool>| important || old != Some(true);
        let mut set = |property: usize, yes: bool| {
            if beats(said.flags[property].map(|(important, _)| important)) {
                said.flags[property] = Some((important, yes));
            }
        };
        let no_padding = |length: &str| length == "0%" || is_zero(length);
        match name.trim().to_ascii_lowercase().as_str() {
            "display" => {
                set(GONE, value == "none");
                if let Some(boxed) = is_box(value) {
                    set(BOXED, boxed);
                }
            }
            "height" => set(FLAT, is_zero(value)),
            "max-height" => set(FLAT_MAX, is_zero(value)),
            "overflow" | "overflow-y" => set(CLIPPED, value == "hidden"),
            "min-height" => set(NO_FLOOR, value == "auto" || is_zero(value)),
            "padding-top" => set(FLUSH_TOP, no_padding(value)),
            "padding-bottom" => set(FLUSH_BOTTOM, no_padding(value)),
            "padding" => {
                // One value is for all sides; with three or four the third is the bottom one.
                let sides: Vec<&str> = value.split_whitespace().collect();
                let top = sides.first().copied().unwrap_or_default();
                set(FLUSH_TOP, no_padding(top));
                set(FLUSH_BOTTOM, no_padding(sides.get(2).copied().unwrap_or(top)));
            }
            "white-space" if beats(said.space.map(|(important, _)| important)) => {
                let space = match value {
                    "pre" => Space::Pre,
                    "pre-wrap" => Space::PreWrap,
                    _ => Space::Normal,
                };
                said.space = Some((important, space));
            }
            _ => {}
        }
    }
    said
}

/// Whether an element shown this way has a height a browser minds. `None` when the value
/// does not tell.
fn is_box(display: &str) -> Option<bool> {
    match display {
        "block" | "inline-block" | "flex" | "inline-flex" | "grid" | "inline-grid" | "list-item" | "flow-root" => {
            Some(true)
        }
        "inline" | "inline-table" | "contents" | "initial" | "unset" => Some(false),
        other => (other.starts_with("table") || other.starts_with("ruby")).then_some(false),
    }
}

/// The elements that are such a box when no style says otherwise. A browser ignores the
/// height of the rest: text in a line, tables and their parts, and names it does not know.
fn is_box_tag(tag: &str) -> bool {
    matches!(
        tag,
        "div"
            | "p"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "main"
            | "nav"
            | "aside"
            | "address"
            | "center"
            | "blockquote"
            | "ul"
            | "ol"
            | "li"
            | "dl"
            | "dt"
            | "dd"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "pre"
            | "figure"
            | "figcaption"
            | "form"
            | "fieldset"
            | "hr"
            | "img"
    )
}

/// What a browser weighs a selector by: ids, then classes and attributes, then tags.
type Specificity = (usize, usize, usize);
/// Which of two values wins: `!important`, the `style` attribute, the stronger selector,
/// and the later rule.
type Rank = (bool, bool, Specificity, usize);

/// The winning value of each property for one element.
#[derive(Default)]
struct Cascade {
    flags: [Option<(Rank, bool)>; FLAGS],
    space: Option<(Rank, Space)>,
    /// One of the blocks takes the box away by itself.
    clips: bool,
}

impl Cascade {
    fn add(&mut self, said: &Said, inline: bool, specificity: Specificity, order: usize) {
        for (slot, value) in self.flags.iter_mut().zip(said.flags) {
            let Some((important, yes)) = value else { continue };
            let rank = (important, inline, specificity, order);
            if slot.is_none_or(|(old, _)| rank >= old) {
                *slot = Some((rank, yes));
            }
        }
        if let Some((important, space)) = said.space {
            let rank = (important, inline, specificity, order);
            if self.space.is_none_or(|(old, _)| rank >= old) {
                self.space = Some((rank, space));
            }
        }
        self.clips |= said.clips();
    }

    /// `display:none`, or no height with the overflow cut off on a box that then is empty.
    fn effect(&self, tag: &str) -> Effect {
        let says = |flag: usize| self.flags[flag].map(|(_, yes)| yes);
        let flat = says(FLAT) == Some(true) || says(FLAT_MAX) == Some(true);
        let boxed = says(BOXED).unwrap_or_else(|| is_box_tag(tag));
        let padded = says(FLUSH_TOP) == Some(false) || says(FLUSH_BOTTOM) == Some(false);
        let held_open = says(NO_FLOOR) == Some(false) || padded;
        let clipped = self.clips && boxed && flat && says(CLIPPED) == Some(true) && !held_open;
        Effect { hide: says(GONE) == Some(true) || clipped, space: self.space.map(|(_, space)| space) }
    }
}

/// What the styles do to an element that the text view cares about.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Effect {
    pub(super) hide: bool,
    pub(super) space: Option<Space>,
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

/// A rule: the element it is about, and what must stand above it, nearest first.
/// `true` means "directly above" (`a > b`), `false` "somewhere above" (`a b`).
struct Rule {
    target: Compound,
    above: Vec<(bool, Compound)>,
    specificity: Specificity,
    said: Said,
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
                        // `#a#b` fits no element.
                        _ if compound.id.as_ref().is_some_and(|id| *id != name) => return None,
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
    /// A rule that shows had no room: then the sheet cannot be trusted to hide anything.
    unsure: bool,
}

impl Rules {
    /// The rules of a style sheet. With `only_shows` the sheet is not for this view for
    /// sure (its `media`), so it can only show.
    pub(super) fn read(&mut self, css: &str, only_shows: bool) {
        let css = without_comments(css).replace("<!--", " ").replace("-->", " ");
        self.read_block(&css, only_shows, 0);
    }

    /// The rules of a sheet or of the inside of an `@media` block and the like.
    fn read_block(&mut self, css: &str, only_shows: bool, depth: usize) {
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
                            self.add(prelude, body, only_shows, depth);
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
        // A browser closes what the end of the sheet leaves open.
        if open.first() == Some(&b'{')
            && let (Some(prelude), Some(body)) = (css.get(start..block - 1), css.get(block..))
        {
            self.add(prelude, body, true, depth);
        }
    }

    fn add(&mut self, prelude: &str, declarations: &str, only_shows: bool, depth: usize) {
        let prelude = prelude.trim();
        if prelude.starts_with('@') {
            // A rule in such a block may apply or not: it can only show.
            if depth < MAX_BLOCKS && may_apply(prelude) {
                self.read_block(declarations, true, depth + 1);
            }
            return;
        }
        // A rule inside a rule is read differently from browser to browser: it hides nothing.
        let mut said = said(declarations);
        if only_shows || declarations.contains('{') {
            said = said.only_shows();
        }
        if said == Said::default() {
            return;
        }
        let shows = said.only_shows();
        let pieces = split_top(prelude, b',');
        let read: Vec<_> = pieces.iter().map(|piece| selector(piece)).collect();
        // One selector that does not read drops what the whole rule hides, as an unknown
        // one does in a browser: better to show a line too many than to hide one it shows.
        let all_read = read.iter().all(Option::is_some);
        for (piece, selector) in pieces.iter().zip(read) {
            let (said, selector) = match selector {
                Some(selector) if all_read => (said, Some(selector)),
                Some(selector) => (shows, Some(selector)),
                None if shows != Said::default() => (shows, loose_selector(piece)),
                None => continue,
            };
            let Some((target, above)) = selector else { continue };
            if said != Said::default() {
                self.keep(target, above, said);
            }
        }
    }

    fn keep(&mut self, target: Compound, above: Vec<(bool, Compound)>, said: Said) {
        if self.rules.len() >= MAX_RULES {
            self.unsure |= said.only_shows() != Said::default();
            return;
        }
        let specificity = above.iter().map(|(_, compound)| compound).chain([&target]).fold((0, 0, 0), |sum, c| {
            (
                sum.0 + usize::from(c.id.is_some()),
                sum.1 + c.classes.len() + c.attributes.len(),
                sum.2 + usize::from(c.tag.is_some()),
            )
        });
        let index = self.rules.len();
        match (&target.id, target.classes.first(), &target.tag) {
            (Some(id), _, _) => self.by_id.entry(id.clone()).or_default().push(index),
            (None, Some(class), _) => self.by_class.entry(class.clone()).or_default().push(index),
            (None, None, Some(tag)) => self.by_tag.entry(tag.clone()).or_default().push(index),
            (None, None, None) => self.any.push(index),
        }
        self.rules.push(Rule { target, above, specificity, said });
    }

    /// What the `style` attribute and the sheet do to this element, given the elements above
    /// it (the page first).
    pub(super) fn effect_on(&mut self, keys: &Keys, path: &[Keys], inline: &Said) -> Effect {
        let mut cascade = Cascade::default();
        cascade.add(inline, true, (0, 0, 0), 0);
        let alone = cascade.effect(&keys.tag);
        if self.rules.is_empty() || self.unsure || self.work > MAX_WORK {
            return alone;
        }
        let nothing = Vec::new();
        let mut candidates: Vec<usize> = self.any.clone();
        candidates.extend(self.by_tag.get(&keys.tag).unwrap_or(&nothing));
        candidates.extend(keys.id.as_ref().and_then(|id| self.by_id.get(id)).unwrap_or(&nothing));
        for class in &keys.classes {
            candidates.extend(self.by_class.get(class).unwrap_or(&nothing));
        }
        candidates.sort_unstable();
        candidates.dedup();
        for index in candidates {
            let rule = &self.rules[index];
            self.work += rule.target.cost(keys);
            if self.work > MAX_WORK {
                break;
            }
            let (fits, work) = fits(rule, keys, path);
            self.work += work;
            if fits {
                cascade.add(&rule.said, false, rule.specificity, index);
            }
        }
        if self.work > MAX_WORK {
            // Half of the rules could miss the one that shows the element again.
            tracing::warn!("too many style rules against too many elements: the rest of the sheet is ignored");
            return alone;
        }
        cascade.effect(&keys.tag)
    }
}

/// Whether the inside of this `@` block may count in a browser on a PC.
fn may_apply(prelude: &str) -> bool {
    let name_end = prelude[1..].find(|c: char| !(c.is_ascii_alphabetic() || c == '-')).map_or(prelude.len(), |i| i + 1);
    let (name, rest) = prelude.split_at(name_end);
    match name.to_ascii_lowercase().as_str() {
        "@media" => crate::original::may_match_pc(rest),
        "@supports" | "@layer" | "@container" | "@scope" | "@-moz-document" => true,
        _ => false,
    }
}

/// For a rule that shows, whose selector this view does not follow: the element it could be
/// about, told by the last part alone. `None` when it needs a pointer, a click or a box of
/// its own (`:hover`, `::before`), or says nothing about the element.
fn loose_selector(text: &str) -> Option<(Compound, Vec<(bool, Compound)>)> {
    let lower = text.to_ascii_lowercase();
    if [":hover", ":focus", ":active", ":checked", ":target", ":before", ":after", "::"]
        .iter()
        .any(|p| lower.contains(p))
    {
        return None;
    }
    let bytes = text.as_bytes();
    let (mut start, mut at, mut depth, mut between) = (0, 0, 0usize, false);
    while at < bytes.len() {
        let next = past_quiet(bytes, at);
        let byte = bytes[at];
        if depth == 0 && next == at && (byte.is_ascii_whitespace() || matches!(byte, b'>' | b'+' | b'~')) {
            between = true;
        } else {
            if std::mem::take(&mut between) {
                start = at;
            }
            match byte {
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        at = next.max(at + 1);
    }
    let last = text.get(start..)?.trim_end();
    let mut compound = Compound { written: last.len(), ..Default::default() };
    let tag_end = name_end(last);
    if is_name(&last[..tag_end]) && !last[tag_end..].starts_with('\\') {
        compound.tag = Some(last[..tag_end].to_ascii_lowercase());
    }
    let mut rest = &last[tag_end..];
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        rest = match c {
            '.' | '#' => {
                let (name, after) = escaped_name(after);
                match (name, c) {
                    (Some(name), '.') => compound.classes.push(name),
                    (Some(name), _) => compound.id = Some(name),
                    (None, _) => {}
                }
                after
            }
            '[' => {
                let (inside, after) = after.split_once(']')?;
                let inside = inside.trim_start();
                let name = &inside[..name_end(inside)];
                if is_name(name) {
                    compound.attributes.push((name.to_ascii_lowercase(), None));
                }
                after
            }
            // A pseudo-class and what it takes in brackets.
            ':' => {
                let after = &after[name_end(after)..];
                match after.strip_prefix('(') {
                    Some(inside) => inside.split_once(')').map_or("", |(_, after)| after),
                    None => after,
                }
            }
            // An escaped letter in a tag name: what follows it is not a class of its own.
            '\\' => after.get(after.chars().next().map_or(0, char::len_utf8)..).unwrap_or_default(),
            _ => after,
        };
    }
    let says_something = compound.tag.is_some()
        || compound.id.is_some()
        || !compound.classes.is_empty()
        || !compound.attributes.is_empty();
    says_something.then(|| (compound, Vec::new()))
}

/// The class or id at the start of `text` and what follows it. A class like `sm\:block` is
/// written with an escape; one written as a number (`\31 `) is not known here.
fn escaped_name(text: &str) -> (Option<String>, &str) {
    let (mut name, mut known, mut end) = (String::new(), true, text.len());
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some((_, letter)) if !letter.is_ascii_hexdigit() => name.push(letter),
                _ => known = false,
            }
        } else if c.is_alphanumeric() || matches!(c, '-' | '_') {
            name.push(c);
        } else {
            end = at;
            break;
        }
    }
    ((known && !name.is_empty()).then_some(name), &text[end..])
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

/// Whether a `<style>` element counts in this view: `Some(false)` as a whole, `Some(true)`
/// only for what it shows, `None` not at all (a sheet for paper or for a phone, or one a
/// browser does not read as CSS).
pub(super) fn sheet_of(style: &Handle) -> Option<bool> {
    let NodeData::Element { attrs, .. } = &style.data else { return None };
    let attrs = attrs.borrow();
    let value = |name: &str| attrs.iter().find(|a| &*a.name.local == name).map(|a| &*a.value);
    if value("type").is_some_and(|kind| !kind.is_empty() && !kind.eq_ignore_ascii_case("text/css")) {
        return None;
    }
    match value("media") {
        Some(query) if !crate::original::matches_media(query, "screen") => {
            crate::original::may_match_pc(query).then_some(true)
        }
        _ => Some(false),
    }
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
