//! Resolve simple, unconditional display rules before stripping the mail's CSS for print.

use std::collections::HashMap;

use html5ever::Attribute;
use markup5ever_rcdom::{NodeData, RcDom};

/// A selector hides a subtree only if every matching display declaration agrees.
/// Unsupported rules that might override it disable this extra pruning for the page.
#[derive(Default)]
pub(super) struct PrintRules {
    classes: HashMap<String, bool>,
    ids: HashMap<String, bool>,
}

impl PrintRules {
    pub(super) fn read(dom: &RcDom) -> Option<Self> {
        let mut rules = Self::default();
        let mut todo = vec![dom.document.clone()];
        while let Some(node) = todo.pop() {
            if let NodeData::Element { name, attrs, .. } = &node.data {
                let in_svg = &*name.ns == "http://www.w3.org/2000/svg";
                if super::is_banned(&name.local, in_svg) {
                    continue;
                }
                if &*name.local == "style" {
                    let mut css = String::new();
                    for child in node.children.borrow().iter() {
                        let NodeData::Text { contents } = &child.data else { return None };
                        css.push_str(&contents.borrow());
                    }
                    if !affects_display(&css) {
                        continue;
                    }
                    if &*name.ns != "http://www.w3.org/1999/xhtml" || !unconditional(&attrs.borrow()) {
                        return None;
                    }
                    rules.add_sheet(&css)?;
                }
            }
            todo.extend(node.children.borrow().iter().cloned());
        }
        Some(rules)
    }

    fn add_sheet(&mut self, css: &str) -> Option<()> {
        // Never interpret strings, escapes, functions, conditional or nested rules as flat CSS.
        if css.contains(['\\', '"', '\'', '@', '(', ')', '[', ']']) {
            return None;
        }
        let css = super::normalize_css_for_scan(css);
        let mut rest = css.trim_ascii();
        while !rest.is_empty() {
            let (rule, tail) = rest.split_once('}')?;
            let (selectors, declarations) = rule.split_once('{')?;
            if declarations.contains('{') {
                return None;
            }
            rest = tail.trim_ascii();
            let Some(hide) = display_none(declarations) else { continue };
            for selector in selectors.split(',').map(str::trim_ascii) {
                let (map, name) = if let Some(name) = selector.strip_prefix('.') {
                    (&mut self.classes, name)
                } else {
                    (&mut self.ids, selector.strip_prefix('#')?)
                };
                if !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                {
                    return None;
                }
                *map.entry(name.to_owned()).or_insert(true) &= hide;
            }
        }
        Some(())
    }

    pub(super) fn hides(&self, attrs: &[Attribute]) -> bool {
        let attr = |name: &str| attrs.iter().find(|a| &*a.name.local == name).map(|a| &*a.value);
        let id = attr("id").and_then(|s| self.ids.get(s));
        let classes = attr("class").unwrap_or_default().split_ascii_whitespace().filter_map(|s| self.classes.get(s));
        let mut hidden = false;
        for hide in classes.chain(id) {
            if !hide {
                return false;
            }
            hidden = true;
        }
        hidden && !attr("style").is_some_and(affects_display)
    }
}

fn unconditional(attrs: &[Attribute]) -> bool {
    attrs.iter().all(|a| match &*a.name.local {
        "type" => a.value.trim_ascii().eq_ignore_ascii_case("text/css"),
        "media" => a.value.trim_ascii().eq_ignore_ascii_case("all"),
        "title" | "disabled" | "scoped" => false,
        _ => true,
    })
}

fn affects_display(css: &str) -> bool {
    let css = css.to_ascii_lowercase();
    css.contains("display") || css.contains("all") || css.contains('\\')
}

fn display_none(declarations: &str) -> Option<bool> {
    let mut found = false;
    for declaration in declarations.split(';') {
        let Some((name, value)) = declaration.split_once(':') else { continue };
        if name.trim_ascii().eq_ignore_ascii_case("all") {
            return Some(false);
        }
        if name.trim_ascii().eq_ignore_ascii_case("display") {
            let value = value.trim_ascii().to_ascii_lowercase();
            if value.strip_suffix("!important").unwrap_or(&value).trim_ascii_end() != "none" {
                return Some(false);
            }
            found = true;
        }
    }
    found.then_some(true)
}
