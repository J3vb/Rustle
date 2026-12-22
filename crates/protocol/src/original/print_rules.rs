//! Resolve newsletter visibility before removing styles from print pages or individual HTML parts.

use std::collections::{HashMap, HashSet};

use html5ever::Attribute;
use markup5ever_rcdom::{Handle, NodeData, RcDom};

use super::rule_budget::RuleBudget;

const FIRST_CHILD: &str = ":first-child";
const LAST_CHILD: &str = ":last-child";
const ONLY_CHILD: &str = ":only-child";
const FIRST_OF_TYPE: &str = ":first-of-type";
const LAST_OF_TYPE: &str = ":last-of-type";
const ONLY_OF_TYPE: &str = ":only-of-type";

// Multiple tests on one property (e.g. zero length vs. zero percent) share its cascade.
#[derive(Clone, Copy)]
enum Flag {
    NoBox,
    Hidden,
    Transparent,
    ZeroMaximum,
    Clips,
    HasMinimum,
    ZeroHeight,
    Sized,
    ZeroMaximumPercent,
    ZeroHeightPercent,
    FixedHeight,
    RelativeHeight,
    Flex,
    Grid,
    Column,
    WrapReverse,
    AlignStart,
    AlignSelfElsewhere,
    Contents,
    TopPadding,
    BottomPadding,
    BorderBox,
    TopMargin,
    BottomMargin,
    Height,
    HeightLimit,
    Positioned,
    Relative,
    Top,
    Bottom,
    Floated,
    Strike,
    AtomicInline,
    FontSize,
    LineHeight,
    MinWidth,
    MinHeight,
    TinyWidth,
    TinyHeight,
    TinyMaxWidth,
    TinyMaxHeight,
}

const PROPERTIES: usize = Flag::TinyMaxHeight as usize + 1;
#[derive(Clone, Copy)]
enum Value {
    Auto,
    Test(bool),
    Pixels(Option<f64>),
    Em(f64),
    Rem(f64),
}

#[derive(Clone, Copy, Default)]
struct Font {
    em: f64,
    rem: f64,
}

impl Value {
    fn resolve(self, font: Font) -> Option<f64> {
        match self {
            Self::Pixels(n) => n,
            Self::Em(n) => Some(n * font.em),
            Self::Rem(n) => Some(n * font.rem),
            Self::Auto => Some(0.0),
            Self::Test(_) => None,
        }
    }
}

type Declarations = [Option<(bool, Value)>; PROPERTIES];
type Specificity = (usize, usize, usize);
type Priority = (bool, bool, Specificity, usize);
type Element = HashSet<String>;

/// Consecutive elements joined by '>'. Each element must satisfy its own compound selector.
type Chain = Vec<Compound>;

#[derive(Default)]
struct Compound {
    required: Vec<String>,
    excluded: Vec<String>,
}

impl Compound {
    fn matches(&self, keys: &Element) -> bool {
        self.required.iter().all(|k| keys.contains(k)) && self.excluded.iter().all(|k| !keys.contains(k))
    }

    fn parse(mut part: &str, specificity: &mut Specificity) -> Option<Self> {
        let mut selector = Self::default();
        while !part.is_empty() {
            // A simple :not() has the specificity of its argument, even on an ancestor.
            let (token, names) = if part.get(..5).is_some_and(|s| s.eq_ignore_ascii_case(":not(")) {
                let (name, rest) = part[5..].split_once(')')?;
                part = rest;
                (name, &mut selector.excluded)
            } else {
                let from = usize::from(part.starts_with(['.', '#', ':']));
                let end = part[from..].find(['.', '#', ':']).map_or(part.len(), |i| from + i);
                let (name, rest) = part.split_at(end);
                part = rest;
                (name, &mut selector.required)
            };
            let prefix = token.starts_with(['.', '#', ':']);
            let name = &token[usize::from(prefix)..];
            if token == "*" {
                names.push(token.to_string());
            } else if token.starts_with(':') {
                let pseudo = token.to_ascii_lowercase();
                let structural = [FIRST_CHILD, LAST_CHILD, ONLY_CHILD, FIRST_OF_TYPE, LAST_OF_TYPE, ONLY_OF_TYPE];
                if !structural.contains(&pseudo.as_str()) {
                    return None;
                }
                specificity.1 += 1;
                names.push(pseudo);
            } else if !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return None;
            } else if prefix {
                if token.starts_with('#') {
                    specificity.0 += 1;
                } else {
                    specificity.1 += 1;
                }
                names.push(token.to_string());
            } else {
                specificity.2 += 1;
                names.push(token.to_ascii_lowercase());
            }
        }
        Some(selector)
    }
}

#[derive(Clone, Copy, Default)]
struct Visibility {
    visible: bool,
    definite_height: bool,
    blockify_children: bool,
    constrained_width: bool,
    clip: Option<Clip>,
    font: Font,
    strike_active: bool,
    formatting: Option<&'static str>,
    tiny: bool,
}

/// The clip and the normal-flow cursor of a zero-height box with vertical padding.
#[derive(Clone, Copy)]
struct Clip {
    start: Option<f64>,
    end: f64,
    cursor: f64,
    uncertain: bool,
    margin: f64,
    top_aligned_items: bool,
}

impl Clip {
    fn outside(&self, start: f64, height: f64) -> bool {
        start >= self.end || !self.uncertain && height > 0.0 && self.start.is_some_and(|edge| start + height <= edge)
    }

    fn past(
        &mut self,
        top: f64,
        outer_height: f64,
        paint_height: f64,
        bottom: f64,
        offset: Option<f64>,
        definite: bool,
    ) -> bool {
        // An unknown height, including one with only a minimum, can move
        // this box's bottom or a later box down into the visible area.
        self.uncertain |= !definite;
        let gap = self.margin.max(top);
        // Relative positioning moves the painted box, leaving the space
        // occupied by the block in normal flow unchanged for its siblings.
        let past = offset.is_some_and(|dy| self.outside(self.cursor + gap + dy, paint_height));
        if outer_height > 0.0 {
            self.cursor += gap + outer_height;
            self.margin = bottom;
        } else {
            self.margin = gap.max(bottom);
        }
        past
    }
}

#[derive(Default)]
pub(super) struct Resolved {
    pub formatting: Vec<(Handle, &'static str)>,
    pub images: Vec<Handle>,
}

struct Rule {
    target: Compound,
    parents: Chain,
    ancestors: Vec<Chain>,
    specificity: Specificity,
    order: usize,
    declarations: Declarations,
}

impl Rule {
    fn matches(&self, keys: &Element, ancestors: &[Element]) -> bool {
        if !self.target.matches(keys) || self.parents.len() > ancestors.len() {
            return false;
        }
        let (mut above, parents) = ancestors.split_at(ancestors.len() - self.parents.len());
        if !matches_chain(&self.parents, parents) {
            return false;
        }
        // A space allows a gap. Find the nearest complete chain, since a
        // closer match for just its last element may have the wrong parent.
        for chain in self.ancestors.iter().rev() {
            let Some(start) = above.windows(chain.len()).rposition(|nodes| matches_chain(chain, nodes)) else {
                return false;
            };
            above = &above[..start];
        }
        true
    }
}

fn matches_chain(chain: &[Compound], nodes: &[Element]) -> bool {
    chain.iter().zip(nodes).all(|(selector, node)| selector.matches(node))
}

#[derive(Default)]
struct PrintRules {
    // Look up rules by one part of their rightmost selector, e.g. ".preview" in "div p.preview".
    rules: HashMap<String, Vec<Rule>>,
    order: usize,
    selectors: usize,
    budget: RuleBudget,
}

/// More selectors than this in one HTML part are not read: every rule takes memory.
const MAX_SELECTORS: usize = 20_000;

/// Drop hidden subtrees while the elements still have their classes, ids and styles.
/// The page builder strips the styles afterwards, including rules we did not interpret.
pub(super) fn prune(dom: &RcDom, budget: &RuleBudget) -> Resolved {
    prune_for(dom, "print", budget)
}

/// Each HTML part must resolve its own screen styles before being joined to another part.
pub(super) fn prune_screen(dom: &RcDom, budget: &RuleBudget) -> Resolved {
    prune_for(dom, "screen", budget)
}

fn prune_for(dom: &RcDom, medium: &str, budget: &RuleBudget) -> Resolved {
    let mut resolved = Resolved::default();
    let rules = PrintRules { budget: budget.clone(), ..PrintRules::read(dom, medium) };
    let mut ancestors = Vec::new();
    let root = Visibility { visible: true, font: Font { em: 16.0, rem: 16.0 }, ..Default::default() };
    let mut todo = vec![(dom.document.clone(), 0, Element::new(), root)];
    while let Some((node, depth, keys, mut parent)) = todo.pop() {
        ancestors.truncate(depth);
        ancestors.push(keys);
        // Count elements before pruning: hidden siblings count, text and comments do not.
        let mut children = node.children.borrow_mut();
        let mut count = 0usize;
        let mut bounds = HashMap::new();
        for child in children.iter() {
            if let NodeData::Element { name, .. } = &child.data {
                count += 1;
                bounds.entry((name.ns.clone(), name.local.clone())).or_insert((count, count)).1 = count;
            }
        }
        // Direct text starts in the content box. A top-only padding clip can
        // still show an offset child, but it does not reach that text.
        let text_visible = parent.visible && parent.clip.is_none_or(|clip| clip.end > 0.0);
        let mut position = 0;
        children.retain(|child| {
            let NodeData::Element { name, attrs, .. } = &child.data else { return text_visible };
            position += 1;
            let (first, last) = bounds[&(name.ns.clone(), name.local.clone())];
            let attrs = attrs.borrow();
            let in_svg = &*name.ns == "http://www.w3.org/2000/svg";
            if attr(&attrs, "hidden").is_some() || super::is_banned(&name.local, in_svg) {
                return false;
            }
            let mut keys = Element::from(["*".to_string(), str::to_ascii_lowercase(&name.local)]);
            if position == 1 {
                keys.insert(FIRST_CHILD.to_string());
            }
            if position == count {
                keys.insert(LAST_CHILD.to_string());
            }
            if count == 1 {
                keys.insert(ONLY_CHILD.to_string());
            }
            if position == first {
                keys.insert(FIRST_OF_TYPE.to_string());
            }
            if position == last {
                keys.insert(LAST_OF_TYPE.to_string());
            }
            if first == last {
                keys.insert(ONLY_OF_TYPE.to_string());
            }
            if let Some(id) = attr(&attrs, "id") {
                keys.insert(format!("#{id}"));
            }
            if let Some(names) = attr(&attrs, "class") {
                keys.extend(names.split_ascii_whitespace().map(|name| format!(".{name}")));
            }
            let single_token = parent.clip.is_some() && {
                let children = child.children.borrow();
                matches!(children.first().map(|node| &node.data), Some(NodeData::Text { contents })
                    if children.len() == 1 && contents.borrow().split_whitespace().nth(1).is_none())
            };
            let style = rules.visibility(&name.local, &keys, &ancestors, &attrs, &mut parent, single_token);
            let Some(show) = style else { return false };
            if !show.visible && child.children.borrow().is_empty() {
                return false;
            }
            if let Some(style) = show.formatting {
                resolved.formatting.push((child.clone(), style));
            }
            if show.visible && !show.tiny && &*name.local == "img" {
                resolved.images.push(child.clone());
            }
            todo.push((child.clone(), ancestors.len(), keys, show));
            true
        });
    }
    resolved
}

fn attr<'a>(attrs: &'a [Attribute], name: &str) -> Option<&'a str> {
    attrs.iter().find(|a| &*a.name.local == name).map(|a| &*a.value)
}

impl PrintRules {
    fn read(dom: &RcDom, medium: &str) -> Self {
        let mut rules = Self::default();
        // Raw MIME parts do not yet include the base sheet added by safe_page.
        // Apply it first so em lengths agree with the eventual screen and print pages.
        rules.add_sheet(super::BASE_CSS, medium);
        let mut todo = vec![dom.document.clone()];
        while let Some(node) = todo.pop() {
            if let NodeData::Element { name, attrs, .. } = &node.data {
                let in_svg = &*name.ns == "http://www.w3.org/2000/svg";
                if super::is_banned(&name.local, in_svg) {
                    continue;
                }
                if &*name.local == "style"
                    && &*name.ns == "http://www.w3.org/1999/xhtml"
                    && applies_to(&attrs.borrow(), medium)
                {
                    let mut css = String::new();
                    for child in node.children.borrow().iter() {
                        if let NodeData::Text { contents } = &child.data {
                            css.push_str(&contents.borrow());
                        }
                    }
                    rules.add_sheet(&css, medium);
                }
            }
            // Later equal-priority rules win, including across style elements.
            todo.extend(node.children.borrow().iter().rev().cloned());
        }
        rules
    }

    fn add_sheet(&mut self, css: &str, medium: &str) {
        enum Scope<'a> {
            Sheet,
            Rule(&'a str),
            Skip,
        }
        let css = mask_values(css);
        let mut stack = vec![Scope::Sheet];
        let mut start = 0;
        for (i, brace) in css.match_indices(['{', '}']) {
            let part = css[start..i].trim_ascii();
            start = i + 1;
            if brace == "{" {
                let scope = if !matches!(stack.last(), Some(Scope::Sheet)) {
                    Scope::Skip
                } else if let Some(at) = part.strip_prefix('@') {
                    let at = at.to_ascii_lowercase();
                    match at.strip_prefix("media") {
                        Some(query) if matches_media(query, medium) => Scope::Sheet,
                        _ => Scope::Skip,
                    }
                } else {
                    Scope::Rule(part)
                };
                stack.push(scope);
            } else if let Some(Scope::Rule(selectors)) = stack.pop() {
                let values = declarations(part);
                if values.iter().all(Option::is_none) {
                    continue;
                }
                self.order += 1;
                for selector in selectors.split(',') {
                    self.add_selector(selector.trim_ascii(), values);
                }
            }
        }
    }

    /// Tags, classes, ids and structural pseudo-classes, optionally scoped by ancestors.
    fn add_selector(&mut self, selector: &str, declarations: Declarations) {
        if self.selectors >= MAX_SELECTORS {
            return;
        }
        self.selectors += 1;
        let mut ancestors = Vec::new();
        let mut parents = Chain::new();
        let mut child = false;
        let mut specificity = (0, 0, 0);
        for part in selector.replace('>', " > ").split_ascii_whitespace() {
            if part == ">" {
                if child || parents.is_empty() {
                    return;
                }
                child = true;
                continue;
            }
            if !child && !parents.is_empty() {
                ancestors.push(std::mem::take(&mut parents));
            }
            child = false;
            let Some(compound) = Compound::parse(part, &mut specificity) else { return };
            parents.push(compound);
        }
        if child {
            return;
        }
        let Some(target) = parents.pop() else { return };
        let key = target.required.last().cloned().unwrap_or_else(|| "*".to_string());
        let rule = Rule { target, parents, ancestors, specificity, order: self.order, declarations };
        self.rules.entry(key).or_default().push(rule);
    }

    /// Display, opacity and clipping can hide a whole subtree. A descendant can restore visibility.
    fn visibility(
        &self,
        tag: &str,
        keys: &Element,
        ancestors: &[Element],
        attrs: &[Attribute],
        parent: &mut Visibility,
        single_token: bool,
    ) -> Option<Visibility> {
        use Flag::*;

        let mut winners: [Option<(Priority, Value)>; PROPERTIES] = [None; PROPERTIES];
        let mut apply = |values: Declarations, inline, specificity, order| {
            for (slot, value) in winners.iter_mut().zip(values) {
                let Some((important, flag)) = value else { continue };
                let rank = (important, inline, specificity, order);
                if slot.is_none_or(|(old, _)| rank >= old) {
                    *slot = Some((rank, flag));
                }
            }
        };
        for rule in keys.iter().filter_map(|key| self.rules.get(key)).flatten() {
            if !self.budget.spend(1 + rule.ancestors.len() * ancestors.len()) {
                break;
            }
            if rule.matches(keys, ancestors) && self.budget.spend(PROPERTIES) {
                apply(rule.declarations, false, rule.specificity, rule.order);
            }
        }
        if let Some(css) = attr(attrs, "style") {
            apply(declarations(&mask_values(css)), true, (0, 0, 0), 0);
        }
        let chosen = |flag: Flag| match winners[flag as usize] {
            Some((_, Value::Test(value))) => Some(value),
            _ => None,
        };
        if chosen(NoBox) == Some(true) {
            return None;
        }
        // Font-size percentages and em use the inherited size. Other em lengths
        // use the winning size on the element itself, and rem uses the root.
        let value = |flag: Flag| winners[flag as usize].map(|(_, v)| v);
        let em = value(FontSize).and_then(|v| v.resolve(parent.font)).unwrap_or(parent.font.em);
        let font = Font { em, rem: if tag == "html" { em } else { parent.font.rem } };
        let pixels = |flag| value(flag).map_or(Some(0.0), |v| v.resolve(font));
        let yes = |flag| chosen(flag) == Some(true);
        // Direct children of flex and grid containers get block boxes, even spans.
        // A display:contents wrapper contributes no box of its own.
        let item = parent.blockify_children && !yes(Contents);
        let sized = item || chosen(Sized).unwrap_or_else(|| sized_by_default(tag));
        // A percentage height needs a definite containing block. Otherwise a
        // zero percentage may still leave the whole paragraph visible.
        let zero_percent = parent.definite_height && (yes(ZeroMaximumPercent) || yes(ZeroHeightPercent));
        let zero = yes(ZeroMaximum) || yes(ZeroHeight) || zero_percent;
        // Overflow clips at the padding edge on both sides of the content box.
        let clipped = sized && zero && yes(Clips) && !yes(HasMinimum);
        let top_padding = pixels(TopPadding);
        let bottom_padding = pixels(BottomPadding);
        let clip_height = if clipped { bottom_padding } else { None };
        // A transparent block still takes up space. Inline boxes, floats,
        // positioned elements and flex/grid items do not stack this way.
        let block = sized && !item && !yes(AtomicInline) && !yes(Positioned) && !yes(Floated);
        let replaced = matches!(tag, "img" | "input" | "button" | "canvas" | "svg" | "video" | "select" | "textarea");
        // For relative positioning top wins, unless it is auto. Bottom shifts the box upwards.
        let offset = match value(Top) {
            _ if !yes(Relative) => Some(0.0),
            None | Some(Value::Auto) => pixels(Bottom).map(|px| -px),
            Some(v) => v.resolve(font),
        };
        let height = pixels(Height).unwrap_or_default();
        let limit = value(HeightLimit).map_or(height, |v| v.resolve(font).unwrap_or_default());
        let minimum = pixels(MinHeight);
        let used = height.min(limit).max(minimum.unwrap_or_default());
        let padding = top_padding.zip(bottom_padding).map(|(top, bottom)| top + bottom);
        let outer_height =
            if yes(BorderBox) { used.max(padding.unwrap_or_default()) } else { used + padding.unwrap_or_default() };
        let known_height = height > 0.0 && minimum.is_some() && padding.is_some();
        // A declared width can even wrap a single word under overflow-wrap.
        let constrained_width = parent.constrained_width
            || value(TinyWidth).is_some()
            || value(TinyMaxWidth).is_some()
            || attr(attrs, "width").is_some();
        // Keep bottom padding in the cursor. Ignore it at the upper clip edge
        // only for a single token whose line fits inside the content box.
        let content_end = outer_height - bottom_padding.unwrap_or_default();
        let line_fits = value(LineHeight)
            .and_then(|v| v.resolve(font))
            .is_some_and(|line| line > 0.0 && top_padding.unwrap_or_default() + line.max(font.em) <= content_end);
        let paint_height = if known_height
            && single_token
            && !constrained_width
            && line_fits
            && !replaced
            && !clipped
            && !yes(Flex)
            && !yes(Grid)
        {
            content_end
        } else {
            outer_height
        };
        // Top-aligned items in a flex row share an origin. Only this item's
        // margin counts, never the height or margin of the previous item.
        if item
            && !yes(Positioned)
            && !yes(AlignSelfElsewhere)
            && let Some(clip) = parent.clip
            && clip.top_aligned_items
            && pixels(TopMargin)
                .zip(offset)
                .is_some_and(|(top, dy)| clip.outside(top + dy, if known_height { paint_height } else { 0.0 }))
        {
            return None;
        }
        if let Some(clip) = parent.clip.as_mut().filter(|_| block && !replaced) {
            if let Some((top, bottom)) = pixels(TopMargin).zip(pixels(BottomMargin)) {
                if clip.past(top, outer_height, paint_height, bottom, offset, known_height) {
                    return None;
                }
            } else {
                // An unresolved or negative margin may bring later text back into view.
                parent.clip = None;
            }
        }
        if yes(Transparent) || clip_height == Some(0.0) && top_padding == Some(0.0) {
            return None;
        }
        let top_aligned_items = yes(Flex) && yes(AlignStart) && !yes(Column) && !yes(WrapReverse);
        let clip = clip_height.map(|end| Clip {
            start: top_padding.map(|padding| -padding),
            end,
            cursor: 0.0,
            uncertain: false,
            margin: 0.0,
            top_aligned_items,
        });
        let definite = yes(FixedHeight) || parent.definite_height && yes(RelativeHeight);
        let visible = chosen(Hidden).map_or(parent.visible, |hide| !hide);
        let blockify_children = yes(Flex) || yes(Grid) || yes(Contents) && parent.blockify_children;
        // Only embedded pictures use these dimensions. Remote tracking pixels
        // still go through the more conservative filter in the page builder.
        let tiny = if tag == "img" {
            let width = chosen(TinyWidth).unwrap_or_else(|| tiny_attribute(attrs, "width"));
            let height = chosen(TinyHeight).unwrap_or_else(|| tiny_attribute(attrs, "height"));
            let large = |flag| pixels(flag).is_some_and(|n| n > 3.0);
            let narrow = (width || yes(TinyMaxWidth)) && !large(MinWidth);
            narrow || (height || yes(TinyMaxHeight)) && !large(MinHeight)
        } else {
            false
        };
        // Decorations propagate through ordinary inline descendants but stop
        // at atomic inline boxes and out-of-flow descendants. Flex/grid items ignore float.
        let detached = yes(Positioned) || !item && (yes(AtomicInline) || yes(Floated));
        let boundary = parent.strike_active && !yes(Contents) && detached;
        let strike_active = yes(Strike) || matches!(tag, "s" | "del" | "strike") || parent.strike_active && !boundary;
        let formatting = if yes(Strike) {
            Some("text-decoration:line-through")
        } else if boundary {
            Some("display:inline-block")
        } else {
            None
        };
        let definite_height = sized && definite;
        Some(Visibility {
            visible,
            definite_height,
            blockify_children,
            constrained_width,
            clip,
            font,
            strike_active,
            formatting,
            tiny,
        })
    }
}

/// Common HTML block boxes and replaced elements, before any display override.
fn sized_by_default(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "body"
            | "button"
            | "canvas"
            | "center"
            | "dd"
            | "details"
            | "dialog"
            | "dir"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hgroup"
            | "hr"
            | "html"
            | "img"
            | "input"
            | "li"
            | "main"
            | "menu"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "select"
            | "summary"
            | "svg"
            | "textarea"
            | "ul"
            | "video"
    )
}

fn matches_media(query: &str, medium: &str) -> bool {
    query.split(',').map(str::trim_ascii).any(|s| s.eq_ignore_ascii_case(medium) || s.eq_ignore_ascii_case("all"))
}

fn applies_to(attrs: &[Attribute], medium: &str) -> bool {
    attrs.iter().all(|a| match &*a.name.local {
        "type" => a.value.trim_ascii().eq_ignore_ascii_case("text/css"),
        "media" => matches_media(&a.value, medium),
        "title" | "disabled" | "scoped" => false,
        _ => true,
    })
}

/// Keep punctuation inside quoted text, attribute selectors and functions out of the rule parser.
/// Preserve a simple :not() argument only when it cannot contain any rule delimiters.
fn mask_values(css: &str) -> String {
    let css = super::normalize_css_for_scan(css);
    let mut result = String::with_capacity(css.len());
    let mut chars = css.chars();
    let mut quote = None;
    let mut depth = 0;
    while let Some(c) = chars.next() {
        if c == '\\' {
            let _ = chars.next();
            result.push('?');
        } else if let Some(q) = quote {
            if c == q || matches!(c, '\r' | '\n' | '\x0c') {
                quote = None;
            }
        } else if matches!(c, '"' | '\'') {
            quote = Some(c);
            result.push('?');
        } else if c == '('
            && depth == 0
            && result.get(result.len().saturating_sub(4)..).is_some_and(|s| s.eq_ignore_ascii_case(":not"))
            && let Some(arg) = simple_argument(chars.as_str())
        {
            result.push('(');
            result.push_str(arg.trim_ascii());
            result.push(')');
            chars = chars.as_str()[arg.len() + 1..].chars();
        } else if matches!(c, '(' | '[') {
            depth += 1;
            result.push('?');
        } else if depth > 0 {
            if matches!(c, ')' | ']') {
                depth -= 1;
            }
        } else {
            result.push(c);
        }
    }
    result
}

fn simple_argument(tail: &str) -> Option<&str> {
    let (arg, _) = tail.split_once(')')?;
    arg.trim_ascii()
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'#' | b':' | b'_' | b'-' | b'*'))
        .then_some(arg)
}

fn length(value: &str) -> Option<f64> {
    let number = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &value[number.len()..];
    let n = number.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0)?;
    let known =
        matches!(unit, "px" | "pt" | "em" | "rem" | "ex" | "ch" | "cm" | "mm" | "q" | "in" | "pc" | "vw" | "vh");
    (known || unit.is_empty() && n == 0.0).then_some(n)
}

fn percentage(value: &str) -> Option<f64> {
    value.strip_suffix('%')?.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0)
}

fn tiny_attribute(attrs: &[Attribute], name: &str) -> bool {
    attr(attrs, name).is_some_and(|s| super::is_tiny_css_length(&s.trim_ascii().to_ascii_lowercase()))
}

fn pixels(value: &str) -> Option<f64> {
    let zero = length(value) == Some(0.0) || percentage(value) == Some(0.0);
    if zero || matches!(value, "initial" | "unset" | "revert") {
        return Some(0.0);
    }
    let n = length(value)?;
    let unit = &value[value.trim_end_matches(|c: char| c.is_ascii_alphabetic()).len()..];
    // CSS absolute lengths are defined relative to 96 CSS pixels per inch.
    let scale = match unit {
        "px" => 1.0,
        "pt" => 1.0 / 0.75,
        "pc" => 16.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "q" => 96.0 / 101.6,
        _ => return None,
    };
    Some(n * scale)
}

fn dimension(value: &str) -> Value {
    if let Some(n) = length(value) {
        if value.ends_with("rem") {
            return Value::Rem(n);
        }
        if value.ends_with("em") {
            return Value::Em(n);
        }
    }
    Value::Pixels(pixels(value))
}

/// Relative offsets may be negative even though box sizes cannot.
fn relative_offset(value: &str) -> Value {
    if matches!(value, "auto" | "initial" | "unset" | "revert") {
        return Value::Auto;
    }
    let Some(amount) = value.strip_prefix('-') else { return dimension(value) };
    match dimension(amount) {
        Value::Em(n) => Value::Em(-n),
        Value::Rem(n) => Value::Rem(-n),
        Value::Pixels(n) => Value::Pixels(n.map(|px| -px)),
        Value::Auto | Value::Test(_) => Value::Pixels(None),
    }
}

/// Inline flow-root is the two-keyword spelling of inline-block.
fn atomic_inline(value: &str) -> bool {
    let mut words = value.split_ascii_whitespace();
    let inner = |word| matches!(word, "flow-root" | "flex" | "grid" | "table");
    match (words.next(), words.next(), words.next()) {
        (Some("inline"), Some(other), None) | (Some(other), Some("inline"), None) => inner(other),
        _ => matches!(value, "inline-block" | "inline-flex" | "inline-grid" | "inline-table"),
    }
}

/// Skip optional style, variant and weight tokens. A slash starts the line height.
fn shorthand_size(value: &str) -> Option<&str> {
    if matches!(value, "inherit" | "unset" | "initial" | "revert") {
        return Some(value);
    }
    let mut words = value.split_ascii_whitespace().peekable();
    while let Some(word) = words.next() {
        let size = word.split_once('/').map_or(word, |(size, _)| size);
        if length(size).is_some() || percentage(size).is_some() || size == "medium" {
            return words.peek().is_some().then_some(size);
        }
    }
    None
}

fn declarations(css: &str) -> Declarations {
    use Flag::*;

    let mut values: Declarations = [None; PROPERTIES];
    for decl in css.split(';') {
        let Some((name, value)) = decl.split_once(':') else { continue };
        let value = value.trim_ascii().to_ascii_lowercase();
        let (value, important) = match value.rsplit_once('!') {
            Some((v, flag)) if flag.trim_ascii() == "important" => (v.trim_ascii(), true),
            _ => (value.as_str(), false),
        };
        let assign = |slot: &mut Option<(bool, Value)>, flag| {
            if important || !matches!(slot, Some((true, _))) {
                *slot = Some((important, flag));
            }
        };
        let mut set = |key: Flag, flag| assign(&mut values[key as usize], Value::Test(flag));
        let name = name.trim_ascii().to_ascii_lowercase();
        match name.as_str() {
            "display" => {
                let mut words = value.split_ascii_whitespace();
                let flex = words.clone().any(|w| matches!(w, "flex" | "inline-flex"));
                let grid = words.clone().any(|w| matches!(w, "grid" | "inline-grid"));
                let sized = words.any(|w| matches!(w, "block" | "inline-block" | "flow-root" | "list-item"));
                set(NoBox, value == "none");
                set(Sized, sized || flex || grid);
                set(Flex, flex);
                set(Grid, grid);
                set(Contents, value == "contents");
                set(AtomicInline, atomic_inline(value));
            }
            "visibility" => set(Hidden, matches!(value, "hidden" | "collapse")),
            "position" => {
                set(Positioned, matches!(value, "absolute" | "fixed"));
                set(Relative, value == "relative");
            }
            "top" | "inset-block-start" => assign(&mut values[Top as usize], relative_offset(value)),
            "bottom" | "inset-block-end" => assign(&mut values[Bottom as usize], relative_offset(value)),
            "inset" | "inset-block" => {
                let mut sides = value.split_ascii_whitespace();
                let Some(top) = sides.next() else { continue };
                let block = name == "inset-block";
                let bottom = sides.nth(usize::from(!block)).unwrap_or(top);
                if sides.nth(usize::from(!block)).is_none() {
                    assign(&mut values[Top as usize], relative_offset(top));
                    assign(&mut values[Bottom as usize], relative_offset(bottom));
                }
            }
            "flex-direction" => set(Column, value.starts_with("column")),
            "flex-wrap" => set(WrapReverse, value == "wrap-reverse"),
            "flex-flow" => {
                set(Column, value.split_ascii_whitespace().any(|w| w.starts_with("column")));
                set(WrapReverse, value.split_ascii_whitespace().any(|w| w == "wrap-reverse"));
            }
            "align-items" => set(AlignStart, matches!(value, "flex-start" | "start" | "self-start")),
            "align-self" => set(AlignSelfElsewhere, !matches!(value, "auto" | "flex-start" | "start" | "self-start")),
            "float" => set(Floated, matches!(value, "left" | "right" | "inline-start" | "inline-end")),
            "font" | "font-size" => {
                let value = if name == "font" {
                    let Some(size) = shorthand_size(value) else { continue };
                    assign(&mut values[LineHeight as usize], Value::Pixels(None));
                    size
                } else {
                    value
                };
                let size = match value {
                    "initial" | "medium" | "revert" => Value::Pixels(Some(16.0)),
                    "inherit" | "unset" => Value::Em(1.0),
                    _ => percentage(value).map_or_else(|| dimension(value), |n| Value::Em(n / 100.0)),
                };
                assign(&mut values[FontSize as usize], size);
            }
            "line-height" => assign(&mut values[LineHeight as usize], dimension(value)),
            "opacity" => {
                let n = value.strip_suffix('%').unwrap_or(value).parse::<f32>();
                set(Transparent, n.is_ok_and(|v| v.is_finite() && v <= 0.0));
            }
            "box-sizing" => set(BorderBox, value == "border-box"),
            "padding" | "padding-block" => {
                let mut sides = value.split_ascii_whitespace();
                let Some(top) = sides.next() else { continue };
                let bottom = sides.nth(usize::from(name == "padding")).unwrap_or(top);
                assign(&mut values[TopPadding as usize], dimension(top));
                assign(&mut values[BottomPadding as usize], dimension(bottom));
            }
            "padding-top" | "padding-block-start" => assign(&mut values[TopPadding as usize], dimension(value)),
            "padding-bottom" | "padding-block-end" => assign(&mut values[BottomPadding as usize], dimension(value)),
            "margin" | "margin-block" => {
                let mut sides = value.split_ascii_whitespace();
                let Some(top) = sides.next() else { continue };
                let block = name == "margin-block";
                let bottom = sides.nth(usize::from(!block)).unwrap_or(top);
                assign(&mut values[TopMargin as usize], dimension(top));
                assign(&mut values[BottomMargin as usize], dimension(bottom));
            }
            "margin-top" | "margin-block-start" => assign(&mut values[TopMargin as usize], dimension(value)),
            "margin-bottom" | "margin-block-end" => assign(&mut values[BottomMargin as usize], dimension(value)),
            "text-decoration" | "text-decoration-line" => {
                set(Strike, value.split_ascii_whitespace().any(|word| word == "line-through"));
            }
            "width" => set(TinyWidth, super::is_tiny_css_length(value)),
            "max-width" => set(TinyMaxWidth, super::is_tiny_css_length(value)),
            "min-width" => assign(&mut values[MinWidth as usize], dimension(value)),
            "max-height" => {
                set(TinyMaxHeight, super::is_tiny_css_length(value));
                set(ZeroMaximum, length(value) == Some(0.0));
                set(ZeroMaximumPercent, percentage(value) == Some(0.0));
                let limit = match value {
                    "none" | "initial" | "unset" | "revert" => Value::Pixels(Some(f64::INFINITY)),
                    _ => dimension(value),
                };
                assign(&mut values[HeightLimit as usize], limit);
            }
            "overflow" => {
                let mut axes = value.split_ascii_whitespace();
                let first = axes.next();
                let vertical = axes.next().or(first);
                set(Clips, axes.next().is_none() && matches!(vertical, Some("hidden" | "clip")));
            }
            "overflow-y" => set(Clips, matches!(value, "hidden" | "clip")),
            "min-height" => {
                // A zero percentage imposes no minimum, even with a definite parent height.
                let zero = length(value) == Some(0.0) || percentage(value) == Some(0.0);
                set(HasMinimum, !matches!(value, "auto" | "initial" | "unset") && !zero);
                assign(&mut values[MinHeight as usize], dimension(value));
            }
            "height" => {
                set(TinyHeight, super::is_tiny_css_length(value));
                let height = length(value);
                let percent = percentage(value);
                set(ZeroHeight, height == Some(0.0));
                set(ZeroHeightPercent, percent == Some(0.0));
                set(FixedHeight, height.is_some());
                set(RelativeHeight, percent.is_some());
                assign(&mut values[Height as usize], dimension(value));
            }
            "all" => {
                for slot in &mut values {
                    assign(slot, Value::Test(false));
                }
            }
            _ => {}
        }
    }
    values
}
