//! A mail's HTML as a block inside a new mail. Its styles are kept to that block, so a
//! rule like `div{display:none}` cannot reach what the user wrote above it, and what the
//! mail set on its `<html>` and `<body>` moves to the block's own element.

use html5ever::serialize::{SerializeOpts, TraversalScope, serialize};
use markup5ever_rcdom::{Handle, NodeData, RcDom, SerializableHandle};

use super::css::reader::{Piece, Reader};
use super::{View, cleaned, rule_budget};

const CLASS: &str = "rustle-quoted";
/// Holds what the mail lays out by itself (`position:absolute`, negative margins) inside the
/// quote, off what the user wrote. The mail's sheet has no way to select this box.
const FENCE: &str = "<div style=\"position:relative;overflow:auto;contain:paint\">";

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
            let mut css = String::new();
            for text in c.children.borrow().iter() {
                if let NodeData::Text { contents } = &text.data {
                    css.push_str(&contents.borrow());
                }
            }
            match media(c) {
                Media::All => sheets.push_str(&scoped(&css)),
                Media::Only(condition) => sheets.push_str(&format!("@media {condition}{{{}}}", scoped(&css))),
                Media::Unreadable => {}
            }
            return false;
        }
        take_sheets(c, sheets);
        true
    });
}

enum Media {
    All,
    Only(String),
    /// A browser takes such a sheet for none at all.
    Unreadable,
}

/// When a `<style media="...">` sheet applies.
fn media(style: &Handle) -> Media {
    let NodeData::Element { attrs, .. } = &style.data else { return Media::All };
    let attrs = attrs.borrow();
    let Some(media) = attrs.iter().find(|a| &*a.name.local == "media") else { return Media::All };
    let media = media.value.trim();
    let mut open = 0i32;
    for c in media.chars() {
        match c {
            '(' => open += 1,
            ')' => open -= 1,
            c if c.is_ascii_alphanumeric() || c.is_ascii_whitespace() || ",:-./".contains(c) => {}
            _ => return Media::Unreadable,
        }
        if open < 0 {
            return Media::Unreadable;
        }
    }
    match media {
        _ if open != 0 => Media::Unreadable,
        "" => Media::All,
        _ if media.eq_ignore_ascii_case("all") => Media::All,
        _ => Media::Only(media.to_string()),
    }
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
    out.push_str(FENCE);
    out.push_str(&wrapper(&[&root, &body]));
    out.push_str(&content);
    out.push_str("</div></div>");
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
    // After a `}` that closes nothing, the browser drops the rule that follows.
    let mut stray = false;
    while let Some(piece) = reader.read() {
        let last = selectors.len() - 1;
        match piece {
            Piece::Comment => selectors[last].push(' '),
            Piece::Mark(b'}') if round == 0 && depth > 0 => return,
            Piece::Mark(b'}') if round == 0 => stray = true,
            Piece::Mark(b';') if round == 0 => {
                selectors = vec![String::new()];
                at = None;
            }
            Piece::Mark(b',') if round == 0 && at.is_none() => selectors.push(String::new()),
            Piece::Mark(b'{') if round == 0 => {
                match &at {
                    _ if std::mem::take(&mut stray) => declarations(reader, None),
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

/// The inside of a block, up to the `}` that closes it. `None` drops it. Blocks nested in
/// it (CSS nesting) are left out: their selectors are not held inside the quote.
fn declarations(reader: &mut Reader<'_>, mut out: Option<&mut String>) {
    // The closing mark of every bracket we are in.
    let mut open: Vec<u8> = Vec::new();
    // The declaration being read, and whether it turned out to be a nested block.
    let (mut one, mut nested) = (String::new(), false);
    while let Some(piece) = reader.read() {
        match piece {
            Piece::Mark(b'}') if open.is_empty() => break,
            Piece::Mark(b'{') => {
                nested |= open.is_empty();
                open.push(b'}');
            }
            Piece::Function | Piece::Mark(b'(') => open.push(b')'),
            Piece::Mark(b'[') => open.push(b']'),
            Piece::Mark(b) if open.last() == Some(&b) => {
                open.pop();
            }
            _ => {}
        }
        reader.write(piece, &mut one);
        let ends_block = nested && open.is_empty() && piece == Piece::Mark(b'}');
        let ends_declaration = !nested && open.is_empty() && piece == Piece::Mark(b';');
        if ends_block || ends_declaration {
            if ends_declaration && let Some(out) = out.as_deref_mut() {
                out.push_str(&one);
            }
            one.clear();
            nested = false;
        }
    }
    if !nested && let Some(out) = out {
        out.push_str(&one);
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
    fn nested_rules_do_not_reach_out_of_the_quote() {
        let out = scoped("p{color:red; html:has(&) div{display:none} margin:0; @media print{div{top:0}}} b{top:0}");
        assert_eq!(out, ".rustle-quoted p{color:red; margin:0;}.rustle-quoted b{top:0}");
        assert_eq!(scoped("p{a:url(\"x;{\");b:(;{})}"), ".rustle-quoted p{a:url(\"x;{\");b:(;{})}");
    }

    #[test]
    fn a_stray_closing_brace_costs_one_rule_only() {
        let out = scoped("a{color:red}} .lost{top:0} .title{font-size:20px} @media screen{td{top:0}} }");
        assert!(out.contains(".rustle-quoted .title{font-size:20px}"), "{out}");
        assert!(out.contains("@media screen{.rustle-quoted td{top:0}}"), "{out}");
        assert!(!out.contains("lost"), "{out}");
    }

    #[test]
    fn a_sheet_keeps_its_media_condition() {
        let (html, _) = quotable(
            "<html><head><style media=\"print\">.nav{display:none}</style>\
             <style media=\"(max-width: 600px)\">td{width:1px}</style><style media=\"all\">i{top:0}</style>\
             <style media=\"x{\">u{top:0}</style></head><body><p>Text</p></body></html>",
        )
        .unwrap();
        assert!(html.contains("@media print{.rustle-quoted .nav{display:none}}"), "{html}");
        assert!(html.contains("@media (max-width: 600px){.rustle-quoted td{width:1px}}"), "{html}");
        assert!(html.contains(".rustle-quoted i{top:0}") && !html.contains("u{top"), "{html}");
    }

    #[test]
    fn the_quote_is_fenced_off_from_what_the_user_wrote() {
        let (html, _) = quotable("<div style=\"position:absolute;top:0\">over</div>").unwrap();
        let fence = html.find(FENCE).expect("the fence");
        assert!(fence < html.find("rustle-quoted").unwrap() && fence < html.find("over").unwrap(), "{html}");
        assert!(html.ends_with("</div></div></div>"), "{html}");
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
