//! Order mails and receipts put "1 | Soup | €4.50" in three table cells. The text converter
//! gives every cell a line of its own, so one order line became three lines. Before the
//! conversion this joins the cells of such a row into one cell, so the row reads as one line.
//!
//! Only rows of short, one-line cells are joined. A row with a paragraph, a list, a nested
//! table or text next to a picture stays as it was: there the cells are page layout, not a row
//! of values.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use html5ever::{Attribute, QualName};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom};

/// What stands between two joined cells: three spaces that HTML does not fold into one.
const GAP: &str = "\u{a0}\u{a0}\u{a0}";
/// A cell with more text than this is prose, not a value.
const MAX_CELL: usize = 48;
/// A joined row is never longer than this.
const MAX_ROW: usize = 110;
/// Deeper nesting than this inside one cell is left alone.
const MAX_DEPTH: usize = 48;
/// Marks an element that lost a part which a class of the mail hides: see [`note_left_out`].
pub const LEFT_OUT: &str = "rustle-left-out";

/// Join the short table rows of this page, and say how many rows that were. `hiding` are
/// the mail's [`hiding_classes`].
pub fn join_short_rows(dom: &RcDom, hiding: &HashSet<String>) -> usize {
    // Every row, a row before the rows inside it.
    let mut rows = Vec::new();
    let mut todo = vec![dom.document.clone()];
    while let Some(node) = todo.pop() {
        if tag(&node) == Some("tr") {
            rows.push(node.clone());
        }
        todo.extend(node.children.borrow().iter().cloned());
    }
    // Inner rows first: a cell that holds a small table of its own is one line after that.
    rows.iter().rev().filter(|row| join_row(row, hiding)).count()
}

fn tag(node: &Handle) -> Option<&str> {
    match &node.data {
        NodeData::Element { name, .. } => Some(&*name.local),
        _ => None,
    }
}

fn attribute(node: &Handle, wanted: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &node.data else { return None };
    attrs.borrow().iter().find(|a| &*a.name.local == wanted).map(|a| a.value.to_string())
}

/// Class names that some rule in the mail's own CSS hides. Whether such a rule counts
/// (it may sit in a "small screens only" block) is not worked out here: a row that uses
/// one of these classes is simply left alone.
pub fn hiding_classes(document: &Handle) -> HashSet<String> {
    let mut css = String::new();
    let mut todo = vec![document.clone()];
    while let Some(node) = todo.pop() {
        if tag(&node) == Some("style") {
            for child in node.children.borrow().iter() {
                if let NodeData::Text { contents } = &child.data {
                    css.push_str(&contents.borrow());
                    css.push('\n');
                }
            }
        }
        todo.extend(node.children.borrow().iter().cloned());
    }
    let mut found = HashSet::new();
    for rule in css.split('}') {
        let Some((selectors, declarations)) = rule.rsplit_once('{') else { continue };
        if !hides(declarations) {
            continue;
        }
        for part in selectors.split('.').skip(1) {
            let name: String = part.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_')).collect();
            if !name.is_empty() {
                found.insert(name);
            }
        }
    }
    found
}

fn hides(style: &str) -> bool {
    let s: String = style.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    s.contains("display:none") || s.contains("visibility:hidden")
}

#[derive(PartialEq)]
enum Hidden {
    No,
    /// By its own `style="display:none"`: the converter leaves it out for sure.
    Yes,
    /// By a class that the mail's CSS hides somewhere, or it had a part with such a class.
    Maybe,
}

fn hidden(node: &Handle, hiding: &HashSet<String>) -> Hidden {
    if attribute(node, "style").is_some_and(|s| hides(&s)) {
        return Hidden::Yes;
    }
    match attribute(node, "class") {
        Some(classes) if classes.split_whitespace().any(|c| hiding.contains(c)) => Hidden::Maybe,
        _ if attribute(node, LEFT_OUT).is_some() => Hidden::Maybe,
        _ => Hidden::No,
    }
}

/// Notes on `parent` that `gone`, which is about to be taken out as hidden, has a class the
/// mail's CSS hides. Rows with such a class are left alone, also once the part is gone.
pub fn note_left_out(parent: &Handle, gone: &Handle, hiding: &HashSet<String>) {
    if hidden(gone, hiding) != Hidden::Maybe {
        return;
    }
    if let NodeData::Element { attrs, .. } = &parent.data {
        let mut attrs = attrs.borrow_mut();
        if attrs.last().is_none_or(|last| &*last.name.local != LEFT_OUT) {
            let name = QualName::new(None, Default::default(), LEFT_OUT.into());
            attrs.push(Attribute { name, value: Default::default() });
        }
    }
}

/// Wrappers that only start a new line. Their text can move into a joined row. A table
/// counts too: mails wrap a single value in a table of its own to place it.
fn is_plain_block(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "center"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "main"
            | "nav"
            | "aside"
            | "address"
            | "table"
            | "tbody"
            | "thead"
            | "tfoot"
            | "tr"
            | "td"
            | "th"
    )
}

/// Things that draw as more than a piece of a line: a row that holds one is not joined.
fn is_structure(tag: &str) -> bool {
    matches!(
        tag,
        "ul" | "ol"
            | "li"
            | "dl"
            | "dt"
            | "dd"
            | "caption"
            | "pre"
            | "hr"
            | "blockquote"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "form"
            | "figure"
            | "figcaption"
            | "video"
            | "iframe"
            | "svg"
    )
}

#[derive(Debug, PartialEq)]
enum Cell {
    Empty,
    /// One line of text, with its length in characters.
    Line(usize),
    /// A picture and no text. It keeps its own cell and its own line.
    Picture,
    /// Anything else: more than one line, a list, text next to a picture.
    Other,
}

fn cell_kind(cell: &Handle, hiding: &HashSet<String>) -> Cell {
    // (node, depth, false = going in / true = coming out)
    let mut todo: Vec<(Handle, usize, bool)> =
        cell.children.borrow().iter().rev().map(|c| (c.clone(), 1, false)).collect();
    let (mut chars, mut seen_text, mut new_line, mut picture) = (0usize, false, false, false);
    while let Some((node, depth, leaving)) = todo.pop() {
        if leaving {
            new_line = true;
            continue;
        }
        match &node.data {
            NodeData::Text { contents } => {
                let words = contents.borrow().split_whitespace().map(|w| w.chars().count() + 1).sum::<usize>();
                if words == 0 {
                    continue;
                }
                if seen_text && new_line {
                    return Cell::Other;
                }
                (seen_text, new_line) = (true, false);
                chars += words;
                if chars > MAX_CELL + 1 {
                    return Cell::Other;
                }
            }
            NodeData::Element { .. } => {
                let name = tag(&node).unwrap_or_default();
                match hidden(&node, hiding) {
                    Hidden::Yes => continue,
                    Hidden::Maybe => return Cell::Other,
                    Hidden::No => {}
                }
                if depth > MAX_DEPTH || is_structure(name) {
                    return Cell::Other;
                }
                match name {
                    "style" | "script" | "head" | "title" => continue,
                    "img" => picture = true,
                    "br" => new_line = true,
                    _ => {}
                }
                if is_plain_block(name) {
                    new_line = true;
                    todo.push((node.clone(), depth, true));
                }
                todo.extend(node.children.borrow().iter().rev().map(|c| (c.clone(), depth + 1, false)));
            }
            _ => {}
        }
    }
    match (seen_text, picture) {
        (false, false) => Cell::Empty,
        (false, true) => Cell::Picture,
        (true, false) => Cell::Line(chars.saturating_sub(1)),
        (true, true) => Cell::Other,
    }
}

/// The content of a one-line cell as pieces of a line: the text, with bold, links and
/// the like kept, and without the wrappers that would start a new line.
fn pieces(node: &Handle, hiding: &HashSet<String>, depth: usize) -> Vec<Handle> {
    let mut out = Vec::new();
    for child in node.children.borrow().iter() {
        match &child.data {
            NodeData::Text { .. } => out.push(child.clone()),
            NodeData::Element { .. } => {
                let name = tag(child).unwrap_or_default();
                if name == "br" {
                    continue;
                }
                // What `cell_kind` did not look into stays as it is: hidden parts, styles and
                // scripts, and anything deeper than a one-line cell can be.
                let opaque = matches!(name, "style" | "script" | "head" | "title") || depth > MAX_DEPTH;
                if opaque || hidden(child, hiding) != Hidden::No {
                    out.push(child.clone());
                    continue;
                }
                let inner = pieces(child, hiding, depth + 1);
                if is_plain_block(name) {
                    // The wrapper goes away. It must let go of its children first: a node
                    // that is dropped empties everything that still hangs under it.
                    child.children.borrow_mut().clear();
                    out.extend(inner);
                } else {
                    put_into(child, inner);
                    out.push(child.clone());
                }
            }
            _ => {}
        }
    }
    out
}

fn put_into(parent: &Handle, children: Vec<Handle>) {
    for child in &children {
        child.parent.set(Some(Rc::downgrade(parent)));
    }
    *parent.children.borrow_mut() = children;
}

/// Cut the white space at the start and the end of a cell's text, so the gap between
/// two cells is the same everywhere.
fn trim_ends(pieces: &[Handle]) {
    if let Some(NodeData::Text { contents }) = pieces.first().map(|n| &n.data) {
        let trimmed = contents.borrow().trim_start().to_string();
        *contents.borrow_mut() = trimmed.into();
    }
    if let Some(NodeData::Text { contents }) = pieces.last().map(|n| &n.data) {
        let trimmed = contents.borrow().trim_end().to_string();
        *contents.borrow_mut() = trimmed.into();
    }
}

fn join_row(row: &Handle, hiding: &HashSet<String>) -> bool {
    if hidden(row, hiding) != Hidden::No {
        return false;
    }
    let cells: Vec<Handle> =
        row.children.borrow().iter().filter(|c| matches!(tag(c), Some("td" | "th"))).cloned().collect();
    let mut lines: Vec<&Handle> = Vec::new();
    let mut length = 0;
    for cell in &cells {
        match hidden(cell, hiding) {
            // Stays where it is, and stays hidden.
            Hidden::Yes => continue,
            Hidden::Maybe => return false,
            Hidden::No => {}
        }
        match cell_kind(cell, hiding) {
            Cell::Empty | Cell::Picture => {}
            Cell::Line(chars) if chars <= MAX_CELL => {
                length += chars + 3;
                lines.push(cell);
            }
            Cell::Line(_) | Cell::Other => return false,
        }
    }
    if lines.len() < 2 || length > MAX_ROW + 3 {
        return false;
    }
    let mut content: Vec<Handle> = Vec::new();
    for (ix, cell) in lines.iter().enumerate() {
        let part = pieces(cell, hiding, 1);
        trim_ends(&part);
        if ix > 0 {
            content.push(Node::new(NodeData::Text { contents: RefCell::new(GAP.into()) }));
            cell.children.borrow_mut().clear();
        }
        content.extend(part);
    }
    put_into(lines[0], content);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn join(dom: &RcDom) -> usize {
        join_short_rows(dom, &hiding_classes(&dom.document))
    }

    /// The HTML with its short rows joined and how many rows that were, or `None` when no row was.
    fn joined(html: &str) -> Option<(String, usize)> {
        let dom = crate::bounded::dom(html);
        let rows = join(&dom);
        (rows > 0).then(|| (crate::bounded::html_of(&dom).unwrap(), rows))
    }

    fn body_of(html: &str) -> String {
        let Some((out, _)) = joined(html) else { return "(unchanged)".into() };
        let from = out.find("<body>").map(|i| i + 6).unwrap_or(0);
        let to = out.find("</body>").unwrap_or(out.len());
        out[from..to].replace("&nbsp;&nbsp;&nbsp;", " | ").split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn the_cells_of_an_order_line_become_one_cell() {
        let html = "<table><tr><td> 1 </td><td><p>Soup of the day</p></td><td><b>€4.50</b></td></tr></table>";
        assert_eq!(
            body_of(html),
            "<table><tbody><tr><td>1 | Soup of the day | <b>€4.50</b></td><td></td><td></td></tr></tbody></table>"
        );
        assert_eq!(joined(html).unwrap().1, 1);
    }

    #[test]
    fn layout_rows_are_left_alone() {
        // One cell, a paragraph next to a value, two lines in a cell, a list, text next to a picture.
        let long = "word ".repeat(12);
        for html in [
            "<p>No table here</p>".to_string(),
            "<table><tr><td>Only one cell</td></tr></table>".to_string(),
            "<table><tr><td>Only one with text</td><td> </td></tr></table>".to_string(),
            format!("<table><tr><td>{long}</td><td>€4.50</td></tr></table>"),
            "<table><tr><td>Street 1<br>1000 Town</td><td>€4.50</td></tr></table>".to_string(),
            "<table><tr><td><p>Street 1</p><p>1000 Town</p></td><td>€4.50</td></tr></table>".to_string(),
            "<table><tr><td><ul><li>Soup</li></ul></td><td>€4.50</td></tr></table>".to_string(),
            "<table><tr><td><h2>Soup</h2></td><td>€4.50</td></tr></table>".to_string(),
            "<table><tr><td><img src=\"https://example.com/a.png\"> Soup</td><td>€4.50</td></tr></table>".to_string(),
        ] {
            assert_eq!(body_of(&html), "(unchanged)", "{html}");
        }
    }

    #[test]
    fn a_value_wrapped_in_its_own_table_is_still_one_value() {
        // Mails place a single value with a table around it. The row is joined all the same.
        let wrapped = "<table><tr><td><table><tr><td>1</td></tr></table></td><td><table><tr><td><p>Soup</p></td></tr></table></td></tr></table>";
        assert_eq!(body_of(wrapped), "<table><tbody><tr><td>1 | Soup</td><td></td></tr></tbody></table>");
        // The row inside is joined first; then its cell is one line and the outer row follows.
        let nested =
            "<table><tr><td><table><tr><td>Soup</td><td>€4.50</td></tr></table></td><td>Note</td></tr></table>";
        assert_eq!(body_of(nested), "<table><tbody><tr><td>Soup | €4.50 | Note</td><td></td></tr></tbody></table>");
        // A table of two rows in a cell is two lines: the outer row stays as it is.
        let two = "<table><tr><td><table><tr><td>Street 1</td></tr><tr><td>1000 Town</td></tr></table></td><td>Note</td></tr></table>";
        assert_eq!(body_of(two), "(unchanged)");
    }

    #[test]
    fn a_long_row_of_many_cells_is_left_alone() {
        let cell = "<td>about thirty characters long..</td>";
        let three = format!("<table><tr>{}</tr></table>", cell.repeat(3));
        let four = format!("<table><tr>{}</tr></table>", cell.repeat(4));
        assert_ne!(body_of(&three), "(unchanged)");
        assert_eq!(body_of(&four), "(unchanged)");
    }

    #[test]
    fn a_picture_keeps_its_cell_and_the_text_around_it_is_joined() {
        let html = "<table><tr><td><img src=\"https://example.com/soup.png\" alt=\"Soup\"></td><td>Soup</td><td>€4.50</td></tr></table>";
        assert_eq!(
            body_of(html),
            "<table><tbody><tr><td><img src=\"https://example.com/soup.png\" alt=\"Soup\"></td><td>Soup | €4.50</td><td></td></tr></tbody></table>"
        );
    }

    #[test]
    fn hidden_text_stays_hidden() {
        // A hidden cell stays in its own cell. Hidden text inside a cell keeps its wrapper.
        let html = "<table><tr><td>1</td><td style=\"display: none\">secret</td><td><div style=\"display:none\">code</div>Soup</td></tr></table>";
        assert_eq!(
            body_of(html),
            "<table><tbody><tr><td>1 | <div style=\"display:none\">code</div>Soup</td><td style=\"display: none\">secret</td><td></td></tr></tbody></table>"
        );
        // A class that the mail's CSS hides somewhere: hands off the whole row.
        let html = "<style>@media (max-width: 600px) { td.wide, .x { display: none !important } }</style>\
                    <table><tr><td>1</td><td class=\"big wide\">Soup</td><td>€4.50</td></tr></table>";
        assert_eq!(body_of(html), "(unchanged)");
        let html = "<style>.wide { color: red }</style><table><tr><td>1</td><td class=\"wide\">Soup</td></tr></table>";
        assert_ne!(body_of(html), "(unchanged)");
    }

    #[test]
    fn links_and_bold_text_survive_the_join() {
        let html = "<table><tr><th>Track</th><td><a href=\"https://example.com/t\"><div>your <i>order</i></div></a></td></tr></table>";
        assert_eq!(
            body_of(html),
            "<table><tbody><tr><th>Track | <a href=\"https://example.com/t\">your <i>order</i></a></th><td></td></tr></tbody></table>"
        );
    }

    /// Review 22 Dec 2026 (A1): a style inside a cell was skipped when the cell was judged,
    /// and then walked without a limit when the row was joined, which ended the program.
    #[test]
    fn a_deep_tree_behind_a_style_tag_in_a_cell_is_not_walked() {
        let html = format!("<table><tr><td>1</td><td>2<math><style>{}", "<g>".repeat(480));
        let dom = crate::bounded::dom(&html);
        let small_stack = std::thread::Builder::new().stack_size(128 * 1024);
        // The tree itself cannot move to another thread, so the whole job runs there.
        let rows = small_stack.spawn(move || join(&crate::bounded::dom(&html))).unwrap().join().unwrap();
        assert_eq!(rows, 1);
        assert_eq!(join(&dom), 1);
        assert!(crate::bounded::html_of(&dom).unwrap().contains("<td>1&nbsp;&nbsp;&nbsp;2<math><style>"));
    }
}
