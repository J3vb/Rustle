//! Resolve newsletter visibility before stripping all sender CSS from a print page.

use std::collections::{HashMap, HashSet};

use html5ever::Attribute;
use markup5ever_rcdom::{NodeData, RcDom};

const FIRST_CHILD: &str = ":first-child";

// display, visibility, opacity, max-height, overflow-y, min-height.
// Each declaration records !important and the condition tested in visibility().
const PROPERTIES: usize = 6;
type Declarations = [Option<(bool, bool)>; PROPERTIES];
type Specificity = (usize, usize, usize);
type Priority = (bool, bool, Specificity, usize);
type Element = HashSet<String>;

/// Consecutive elements joined by '>'. Each element must match all its names.
type Chain = Vec<Vec<String>>;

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
    let rules = PrintRules::read(dom);
    let mut ancestors = Vec::new();
    let mut todo = vec![(dom.document.clone(), 0, Element::new(), true)];
    while let Some((node, depth, keys, visible)) = todo.pop() {
        ancestors.truncate(depth);
        ancestors.push(keys);
        let mut first_element = true;
        node.children.borrow_mut().retain(|child| {
            let NodeData::Element { name, attrs, .. } = &child.data else { return visible };
            // Text does not count for :first-child, but even a hidden element does.
            let first = std::mem::take(&mut first_element);
            let attrs = attrs.borrow();
            if attr(&attrs, "hidden").is_some() {
                return false;
            }
            let mut keys = Element::from(["*".to_string(), str::to_ascii_lowercase(&name.local)]);
            if first {
                keys.insert(FIRST_CHILD.to_string());
            }
            if let Some(id) = attr(&attrs, "id") {
                keys.insert(format!("#{id}"));
            }
            if let Some(names) = attr(&attrs, "class") {
                keys.extend(names.split_ascii_whitespace().map(|name| format!(".{name}")));
            }
            let Some(show) = rules.visibility(&keys, &ancestors, attr(&attrs, "style"), visible) else {
                return false;
            };
            if !show && child.children.borrow().is_empty() {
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
    fn read(dom: &RcDom) -> Self {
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
                    && applies_to_print(&attrs.borrow())
                {
                    let mut css = String::new();
                    for child in node.children.borrow().iter() {
                        if let NodeData::Text { contents } = &child.data {
                            css.push_str(&contents.borrow());
                        }
                    }
                    rules.add_sheet(&css);
                }
            }
            // Later equal-priority rules win, including across style elements.
            todo.extend(node.children.borrow().iter().rev().cloned());
        }
        rules
    }

    fn add_sheet(&mut self, css: &str) {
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
                        Some(query) if print_media(query) => Scope::Sheet,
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

    /// Tags, classes, ids and :first-child, optionally scoped by ancestors.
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
                    if !token.eq_ignore_ascii_case(FIRST_CHILD) {
                        return;
                    }
                    specificity.1 += 1;
                    names.push(FIRST_CHILD.to_string());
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
    fn visibility(&self, keys: &Element, ancestors: &[Element], inline: Option<&str>, parent: bool) -> Option<bool> {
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
        let [display, visibility, opacity, zero_max, clips_y, has_min] = chosen;
        // A minimum height can keep the box open even if its maximum height is zero.
        let collapsed = zero_max == Some(true) && clips_y == Some(true) && has_min != Some(true);
        if display == Some(true) || opacity == Some(true) || collapsed {
            return None;
        }
        Some(visibility.map_or(parent, |hidden| !hidden))
    }
}

fn print_media(query: &str) -> bool {
    query.split(',').map(str::trim_ascii).any(|s| s.eq_ignore_ascii_case("print") || s.eq_ignore_ascii_case("all"))
}

fn applies_to_print(attrs: &[Attribute]) -> bool {
    attrs.iter().all(|a| match &*a.name.local {
        "type" => a.value.trim_ascii().eq_ignore_ascii_case("text/css"),
        "media" => print_media(&a.value),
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

fn zero_length(value: &str) -> bool {
    let number = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &value[number.len()..];
    matches!(unit, "" | "px" | "pt" | "em" | "rem" | "ex" | "ch" | "cm" | "mm" | "in" | "pc" | "vw" | "vh")
        && number.parse::<f64>() == Ok(0.0)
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
        let (property, flag) = match name.trim_ascii().to_ascii_lowercase().as_str() {
            "display" => (Some(0), value == "none"),
            "visibility" => (Some(1), matches!(value, "hidden" | "collapse")),
            "opacity" => {
                let n = value.strip_suffix('%').unwrap_or(value).parse::<f32>();
                (Some(2), n.is_ok_and(|v| v.is_finite() && v <= 0.0))
            }
            "max-height" => (Some(3), zero_length(value)),
            "overflow" => {
                let mut axes = value.split_ascii_whitespace();
                let first = axes.next();
                let vertical = axes.next().or(first);
                (Some(4), axes.next().is_none() && matches!(vertical, Some("hidden" | "clip")))
            }
            "overflow-y" => (Some(4), matches!(value, "hidden" | "clip")),
            "min-height" => (Some(5), !matches!(value, "auto" | "initial" | "unset") && !zero_length(value)),
            "all" => (None, false),
            _ => continue,
        };
        for (index, slot) in values.iter_mut().enumerate() {
            if property.is_none_or(|p| p == index) && (important || !matches!(slot, Some((true, _)))) {
                *slot = Some((important, flag));
            }
        }
    }
    values
}
