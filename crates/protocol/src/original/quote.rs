//! A mail's HTML as a block inside a new mail. Its styles are kept to that block, so a
//! rule like `div{display:none}` cannot reach what the user wrote above it, and what the
//! mail set on its `<html>` and `<body>` moves to the block's own element.

use html5ever::serialize::{SerializeOpts, TraversalScope, serialize};
use markup5ever_rcdom::{Handle, NodeData, RcDom, SerializableHandle};

use super::css::reader::{Piece, Reader};
use super::{View, cleaned, rule_budget};

const CLASS: &str = "rustle-quoted";

/// One part of a mail for quoting, cleaned like the page Rustle shows. Pictures are
/// still named `/pic?src=…`.
pub(crate) fn quotable(html: &str) -> Option<(String, Vec<String>)> {
    let (dom, pictures) = cleaned(html, View::Original, &rule_budget::RuleBudget::new())?;
    Some((block(&dom)?, pictures))
}

fn element(node: &Handle, tag: &str) -> bool {
    matches!(&node.data, NodeData::Element { name, .. } if &*name.local == tag)
}

fn child(node: &Handle, tag: &str) -> Option<Handle> {
    node.children.borrow().iter().find(|n| element(n, tag)).cloned()
}

/// Take every style sheet out of the tree, in the order of the page.
fn take_sheets(node: &Handle, sheets: &mut String) {
    node.children.borrow_mut().retain(|c| {
        if element(c, "style") {
            for text in c.children.borrow().iter() {
                if let NodeData::Text { contents } = &text.data {
                    sheets.push_str(&scoped(&contents.borrow()));
                }
            }
            return false;
        }
        take_sheets(c, sheets);
        true
    });
}

fn block(dom: &RcDom) -> Option<String> {
    let mut sheets = String::new();
    take_sheets(&dom.document, &mut sheets);
    let root = child(&dom.document, "html")?;
    let body = child(&root, "body")?;
    let mut content = Vec::new();
    let opts = || SerializeOpts {
        scripting_enabled: false,
        traversal_scope: TraversalScope::IncludeNode,
        create_missing_parent: false,
    };
    for node in body.children.borrow().iter() {
        let handle: SerializableHandle = node.clone().into();
        serialize(&mut content, &handle, opts()).ok()?;
    }
    let content = String::from_utf8(content).ok()?;
    let mut out = String::new();
    if !sheets.is_empty() {
        out = format!("<style>{sheets}</style>");
    }
    out.push_str(&wrapper(&[&root, &body]));
    out.push_str(&content);
    out.push_str("</div>");
    Some(out)
}

fn wrapper(from: &[&Handle]) -> String {
    let mut class = CLASS.to_string();
    let (mut style, mut other) = (String::new(), String::new());
    for node in from {
        let NodeData::Element { attrs, .. } = &node.data else { continue };
        // Old colour attributes first, so the mail's `style` wins over them.
        for (name, property) in [("bgcolor", "background-color"), ("text", "color")] {
            if let Some(a) = attrs.borrow().iter().find(|a| &*a.name.local == name) {
                let colour: String = a.value.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '#').collect();
                style.push_str(&format!("{property}:{colour};"));
            }
        }
        for a in attrs.borrow().iter() {
            match &*a.name.local {
                "class" => class.push_str(&format!(" {}", a.value)),
                "style" => style.push_str(&format!("{};", a.value.trim_end_matches(';'))),
                "dir" | "lang" | "id" => other.push_str(&format!(" {}=\"{}\"", &*a.name.local, escaped(&a.value))),
                _ => {}
            }
        }
    }
    let style = if style.is_empty() { style } else { format!(" style=\"{}\"", escaped(&style)) };
    format!("<div class=\"{}\"{other}{style}>", escaped(&class))
}

fn escaped(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The sheet with every selector held inside the block.
fn scoped(css: &str) -> String {
    let mut reader = Reader::new(css);
    let mut out = String::new();
    rules(&mut reader, &mut out, 0);
    out.replace("</", "<\\/")
}

/// Rules up to the end of the sheet, or of the `@media` block we are in.
fn rules(reader: &mut Reader<'_>, out: &mut String, depth: usize) {
    let mut selectors = vec![String::new()];
    let (mut at, mut round) = (None, 0usize);
    while let Some(piece) = reader.read() {
        let last = selectors.len() - 1;
        match piece {
            Piece::Comment => selectors[last].push(' '),
            Piece::Mark(b'}') if round == 0 => return,
            Piece::Mark(b';') if round == 0 => {
                selectors = vec![String::new()];
                at = None;
            }
            Piece::Mark(b',') if round == 0 && at.is_none() => selectors.push(String::new()),
            Piece::Mark(b'{') if round == 0 => {
                match &at {
                    None => {
                        let held: Vec<_> = selectors.iter().map(|s| held(s)).collect();
                        out.push_str(&held.join(","));
                        out.push('{');
                        declarations(reader, Some(out));
                        out.push('}');
                    }
                    Some(name) if (name == "media" || name == "supports") && depth < 8 => {
                        out.push_str(selectors.join(",").trim());
                        out.push('{');
                        rules(reader, out, depth + 1);
                        out.push('}');
                    }
                    Some(_) => declarations(reader, None),
                }
                selectors = vec![String::new()];
                at = None;
            }
            _ => {
                match piece {
                    Piece::At if selectors.iter().all(|s| s.trim().is_empty()) => {
                        at = Some(reader.said.to_ascii_lowercase());
                    }
                    Piece::Function | Piece::Mark(b'(' | b'[') => round += 1,
                    Piece::Mark(b')' | b']') => round = round.saturating_sub(1),
                    _ => {}
                }
                reader.write(piece, &mut selectors[last]);
            }
        }
    }
}

/// The inside of a block, up to the `}` that closes it. `None` drops it.
fn declarations(reader: &mut Reader<'_>, mut out: Option<&mut String>) {
    let mut depth = 0usize;
    while let Some(piece) = reader.read() {
        match piece {
            Piece::Mark(b'{') => depth += 1,
            Piece::Mark(b'}') if depth == 0 => return,
            Piece::Mark(b'}') => depth -= 1,
            _ => {}
        }
        if let Some(out) = out.as_deref_mut() {
            reader.write(piece, out);
        }
    }
}

/// `p` becomes `.rustle-quoted p`; `body.a p` becomes `.rustle-quoted.a p`.
fn held(selector: &str) -> String {
    let mut rest = selector.trim();
    let mut of_page = false;
    loop {
        let after = ["html", "body", ":root"].iter().find_map(|word| {
            let tail = rest.get(word.len()..)?;
            let whole = !tail.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '\\'));
            (rest[..word.len()].eq_ignore_ascii_case(word) && whole).then_some(tail)
        });
        let Some(after) = after else { break };
        of_page = true;
        rest = after;
        // `html > body` is still the page itself.
        let next = after.trim_start().trim_start_matches('>').trim_start();
        if next.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("body")) {
            rest = next;
        }
    }
    if of_page { format!(".{CLASS}{rest}") } else { format!(".{CLASS} {rest}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sheet_only_reaches_the_quoted_block() {
        let css = "div, p.x{display:none} BODY.a p{color:red} html > body{margin:0} :root{--c:1}\
                   @media screen{td{width:1px}} @font-face{font-family:f} a[title=\",{\"]{color:blue}";
        let out = scoped(css);
        for wanted in [
            ".rustle-quoted div,.rustle-quoted p.x{display:none}",
            ".rustle-quoted.a p{color:red}",
            ".rustle-quoted{margin:0}",
            ".rustle-quoted{--c:1}",
            "@media screen{.rustle-quoted td{width:1px}}",
        ] {
            assert!(out.contains(wanted), "{wanted}: {out}");
        }
        assert!(!out.contains("font-face"), "{out}");
        assert!(out.contains(".rustle-quoted a[title="), "{out}");
    }

    #[test]
    fn what_the_body_set_stays_with_the_quote() {
        let (html, _) = quotable(
            "<html><head><style>div{display:none}</style></head><body class=\"n\" bgcolor=\"#000\" \
             style=\"color:#fff\"><p>Text</p><style>p{margin:0}</style></body></html>",
        )
        .unwrap();
        assert!(html.contains("<div class=\"rustle-quoted n\" style=\"background-color:#000;color:#fff;\">"), "{html}");
        assert!(html.contains(".rustle-quoted div{display:none}") && html.contains(".rustle-quoted p{margin:0}"));
        assert_eq!(html.matches("<style>").count(), 1, "{html}");
    }
}
