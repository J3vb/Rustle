//! Resolve newsletter visibility before removing styles from print pages or individual HTML parts.

use std::collections::{HashMap, HashSet};

use html5ever::Attribute;
use markup5ever_rcdom::{NodeData, RcDom};

const FIRST_CHILD: &str = ":first-child";
const LAST_CHILD: &str = ":last-child";

// display:none, visibility, opacity, max-height, overflow-y, min-height, height, display with a sized box.
// Each declaration records !important and the condition tested in visibility().
// Also track zero percentages and whether the parent supplies a definite height.
const PROPERTIES: usize = 12;
type Declarations = [Option<(bool, bool)>; PROPERTIES];
type Specificity = (usize, usize, usize);
type Priority = (bool, bool, Specificity, usize);
type Element = HashSet<String>;

/// Consecutive elements joined by '>'. Each element must match all its names.
type Chain = Vec<Vec<String>>;

#[derive(Clone, Copy)]
struct Visibility {
    visible: bool,
    definite_height: bool,
}

struct Rule {
    target: Vec<String>,
    parents: Chain,
    ancestors: Vec<Chain>,
    specificity: Specificity,
    order: usize,
    declarations: Declarations,
}

impl Rule {
    fn matches(&self, keys: &Element, ancestors: &[Element]) -> bool {
        if !self.target.iter().all(|key| keys.contains(key)) || self.parents.len() > ancestors.len() {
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

fn matches_chain(chain: &[Vec<String>], nodes: &[Element]) -> bool {
    chain.iter().zip(nodes).all(|(names, node)| names.iter().all(|key| node.contains(key)))
}

#[derive(Default)]
struct PrintRules {
    // Look up rules by one part of their rightmost selector, e.g. ".preview" in "div p.preview".
    rules: HashMap<String, Vec<Rule>>,
    order: usize,
}

/// Drop hidden subtrees while the elements still have their classes, ids and styles.
/// The page builder strips the styles afterwards, including rules we did not interpret.
pub(super) fn prune(dom: &RcDom) {
    prune_for(dom, "print");
}

/// Each HTML part must resolve its own screen styles before being joined to another part.
pub(super) fn prune_screen(dom: &RcDom) {
    prune_for(dom, "screen");
}

fn prune_for(dom: &RcDom, medium: &str) {
    let rules = PrintRules::read(dom, medium);
    let mut ancestors = Vec::new();
    let root = Visibility { visible: true, definite_height: false };
    let mut todo = vec![(dom.document.clone(), 0, Element::new(), root)];
    while let Some((node, depth, keys, parent)) = todo.pop() {
        ancestors.truncate(depth);
        ancestors.push(keys);
        // Count elements before pruning: hidden siblings count, text and comments do not.
        let mut children = node.children.borrow_mut();
        let count = children.iter().filter(|child| matches!(child.data, NodeData::Element { .. })).count();
        let mut position = 0;
        children.retain(|child| {
            let NodeData::Element { name, attrs, .. } = &child.data else { return parent.visible };
            position += 1;
            let attrs = attrs.borrow();
            if attr(&attrs, "hidden").is_some() {
                return false;
            }
            let mut keys = Element::from(["*".to_string(), str::to_ascii_lowercase(&name.local)]);
            if position == 1 {
                keys.insert(FIRST_CHILD.to_string());
            }
            if position == count {
                keys.insert(LAST_CHILD.to_string());
            }
            if let Some(id) = attr(&attrs, "id") {
                keys.insert(format!("#{id}"));
            }
            if let Some(names) = attr(&attrs, "class") {
                keys.extend(names.split_ascii_whitespace().map(|name| format!(".{name}")));
            }
            let inline_css = attr(&attrs, "style");
            let Some(show) = rules.visibility(&name.local, &keys, &ancestors, inline_css, parent) else {
                return false;
            };
            if !show.visible && child.children.borrow().is_empty() {
                return false;
            }
            todo.push((child.clone(), ancestors.len(), keys, show));
            true
        });
    }
}

fn attr<'a>(attrs: &'a [Attribute], name: &str) -> Option<&'a str> {
    attrs.iter().find(|a| &*a.name.local == name).map(|a| &*a.value)
}

impl PrintRules {
    fn read(dom: &RcDom, medium: &str) -> Self {
        let mut rules = Self::default();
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

    /// Tags, classes, ids, :first-child and :last-child, optionally scoped by ancestors.
    fn add_selector(&mut self, selector: &str, declarations: Declarations) {
        let mut ancestors = Vec::new();
        let mut parents = Chain::new();
        let mut child = false;
        let mut specificity = (0, 0, 0);
        for mut part in selector.replace('>', " > ").split_ascii_whitespace() {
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
            let mut names = Vec::new();
            while !part.is_empty() {
                let prefix = part.starts_with(['.', '#', ':']);
                let from = usize::from(prefix);
                let end = part[from..].find(['.', '#', ':']).map_or(part.len(), |i| from + i);
                let token = &part[..end];
                let name = &token[from..];
                if token == "*" {
                    names.push(token.to_string());
                } else if token.starts_with(':') {
                    let pseudo = token.to_ascii_lowercase();
                    if !matches!(pseudo.as_str(), FIRST_CHILD | LAST_CHILD) {
                        return;
                    }
                    specificity.1 += 1;
                    names.push(pseudo);
                } else if !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                {
                    return;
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
                part = &part[end..];
            }
            parents.push(names);
        }
        if child {
            return;
        }
        let Some(target) = parents.pop() else { return };
        let Some(key) = target.last().cloned() else { return };
        let rule = Rule { target, parents, ancestors, specificity, order: self.order, declarations };
        self.rules.entry(key).or_default().push(rule);
    }

    /// Display, opacity and clipping can hide a whole subtree. A descendant can restore visibility.
    fn visibility(
        &self,
        tag: &str,
        keys: &Element,
        ancestors: &[Element],
        inline: Option<&str>,
        parent: Visibility,
    ) -> Option<Visibility> {
        let mut winners: [Option<(Priority, bool)>; PROPERTIES] = [None; PROPERTIES];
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
            if rule.matches(keys, ancestors) {
                apply(rule.declarations, false, rule.specificity, rule.order);
            }
        }
        if let Some(css) = inline {
            apply(declarations(&mask_values(css)), true, (0, 0, 0), 0);
        }
        let chosen = winners.map(|winner| winner.map(|(_, value)| value));
        let [none, hidden, clear, max, crop, min, height, sized, max_pct, height_pct, fixed, relative] = chosen;
        let sized = sized.unwrap_or_else(|| sized_by_default(tag));
        // A percentage height needs a definite containing block. Otherwise a
        // zero percentage may still leave the whole paragraph visible.
        let zero_percent = parent.definite_height && (max_pct == Some(true) || height_pct == Some(true));
        let zero = max == Some(true) || height == Some(true) || zero_percent;
        let collapsed = sized && zero && crop == Some(true) && min != Some(true);
        if none == Some(true) || clear == Some(true) || collapsed {
            return None;
        }
        let definite = fixed == Some(true) || parent.definite_height && relative == Some(true);
        let visible = hidden.map_or(parent.visible, |hide| !hide);
        Some(Visibility { visible, definite_height: sized && definite })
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

fn length(value: &str) -> Option<f64> {
    let number = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &value[number.len()..];
    let n = number.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0)?;
    let known = matches!(unit, "px" | "pt" | "em" | "rem" | "ex" | "ch" | "cm" | "mm" | "in" | "pc" | "vw" | "vh");
    (known || unit.is_empty() && n == 0.0).then_some(n)
}

fn percentage(value: &str) -> Option<f64> {
    value.strip_suffix('%')?.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0)
}

fn declarations(css: &str) -> Declarations {
    let mut values: Declarations = [None; PROPERTIES];
    for decl in css.split(';') {
        let Some((name, value)) = decl.split_once(':') else { continue };
        let value = value.trim_ascii().to_ascii_lowercase();
        let (value, important) = match value.rsplit_once('!') {
            Some((v, flag)) if flag.trim_ascii() == "important" => (v.trim_ascii(), true),
            _ => (value.as_str(), false),
        };
        let mut set = |index: usize, flag| {
            if important || !matches!(values[index], Some((true, _))) {
                values[index] = Some((important, flag));
            }
        };
        match name.trim_ascii().to_ascii_lowercase().as_str() {
            "display" => {
                // Both flags must follow the same cascade, including !important and all.
                set(0, value == "none");
                let sized = value.split_ascii_whitespace().any(|word| {
                    matches!(
                        word,
                        "block"
                            | "inline-block"
                            | "flow-root"
                            | "list-item"
                            | "flex"
                            | "inline-flex"
                            | "grid"
                            | "inline-grid"
                    )
                });
                set(7, sized);
            }
            "visibility" => set(1, matches!(value, "hidden" | "collapse")),
            "opacity" => {
                let n = value.strip_suffix('%').unwrap_or(value).parse::<f32>();
                set(2, n.is_ok_and(|v| v.is_finite() && v <= 0.0));
            }
            "max-height" => {
                set(3, length(value) == Some(0.0));
                set(8, percentage(value) == Some(0.0));
            }
            "overflow" => {
                let mut axes = value.split_ascii_whitespace();
                let first = axes.next();
                let vertical = axes.next().or(first);
                set(4, axes.next().is_none() && matches!(vertical, Some("hidden" | "clip")));
            }
            "overflow-y" => set(4, matches!(value, "hidden" | "clip")),
            "min-height" => {
                // A zero percentage imposes no minimum, even with a definite parent height.
                let zero = length(value) == Some(0.0) || percentage(value) == Some(0.0);
                set(5, !matches!(value, "auto" | "initial" | "unset") && !zero);
            }
            "height" => {
                let height = length(value);
                let percent = percentage(value);
                set(6, height == Some(0.0));
                set(9, percent == Some(0.0));
                set(10, height.is_some());
                set(11, percent.is_some());
            }
            "all" => {
                for index in 0..PROPERTIES {
                    set(index, false);
                }
            }
            _ => {}
        }
    }
    values
}
