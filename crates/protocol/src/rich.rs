//! Bold, italic, underline, lists and links while writing a mail.
//!
//! The text itself stays plain. [`Spans`] says which byte ranges of it are
//! bold, italic or underlined, and [`to_html`] turns both into the HTML version
//! that is sent next to the plain text.

use std::collections::BTreeSet;
use std::ops::Range;

/// What the List button puts in front of a line.
pub const BULLET: &str = "• ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Bold,
    Italic,
    Underline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Marks {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

impl Marks {
    pub fn has(self, mark: Mark) -> bool {
        match mark {
            Mark::Bold => self.bold,
            Mark::Italic => self.italic,
            Mark::Underline => self.underline,
        }
    }

    pub fn with(mut self, mark: Mark, on: bool) -> Self {
        match mark {
            Mark::Bold => self.bold = on,
            Mark::Italic => self.italic = on,
            Mark::Underline => self.underline = on,
        }
        self
    }

    pub fn is_plain(self) -> bool {
        self == Self::default()
    }

    /// 1 bold, 2 italic, 4 underline: how a draft stores it.
    pub fn bits(self) -> u8 {
        u8::from(self.bold) | u8::from(self.italic) << 1 | u8::from(self.underline) << 2
    }

    pub fn from_bits(bits: u8) -> Self {
        Self { bold: bits & 1 != 0, italic: bits & 2 != 0, underline: bits & 4 != 0 }
    }
}

/// Which parts of a text are marked: byte ranges in order, not overlapping,
/// none of them plain, neighbours with the same marks joined.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Spans(Vec<(Range<usize>, Marks)>);

impl Spans {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The marks of the byte at `offset`.
    pub fn at(&self, offset: usize) -> Marks {
        let ix = self.0.partition_point(|(r, _)| r.end <= offset);
        self.0.get(ix).filter(|(r, _)| r.start <= offset).map(|(_, m)| *m).unwrap_or_default()
    }

    /// The text in `range` was replaced by `new_len` bytes that carry `marks`.
    pub fn edit(&mut self, range: Range<usize>, new_len: usize, marks: Marks) {
        let after = range.start + new_len;
        let mut out = Vec::with_capacity(self.0.len() + 2);
        for (r, m) in self.0.drain(..) {
            if r.start < range.start {
                out.push((r.start..r.end.min(range.start), m));
            }
            if r.end > range.end {
                out.push((r.start.max(range.end) - range.end + after..r.end - range.end + after, m));
            }
        }
        if new_len > 0 && !marks.is_plain() {
            out.push((range.start..after, marks));
        }
        self.0 = out;
        self.tidy();
    }

    /// `range` cut into pieces with the same marks, plain pieces included.
    fn pieces(&self, range: Range<usize>) -> Vec<(Range<usize>, Marks)> {
        let mut out = Vec::new();
        let mut at = range.start;
        let start_ix = self.0.partition_point(|(r, _)| r.end <= range.start);
        for (r, m) in &self.0[start_ix..] {
            if r.start >= range.end {
                break;
            }
            let (start, end) = (r.start.max(range.start), r.end.min(range.end));
            if start > at {
                out.push((at..start, Marks::default()));
            }
            out.push((start..end, *m));
            at = end;
        }
        if at < range.end {
            out.push((at..range.end, Marks::default()));
        }
        out
    }

    /// True when every byte of `range` has `mark`.
    pub fn all(&self, range: Range<usize>, mark: Mark) -> bool {
        !range.is_empty() && self.pieces(range).iter().all(|(_, m)| m.has(mark))
    }

    /// The marks every byte of `range` has.
    pub fn common(&self, range: Range<usize>) -> Marks {
        let pieces = self.pieces(range);
        let every = |mark| !pieces.is_empty() && pieces.iter().all(|(_, m): &(_, Marks)| m.has(mark));
        Marks { bold: every(Mark::Bold), italic: every(Mark::Italic), underline: every(Mark::Underline) }
    }

    /// Turn `mark` on or off for all of `range`.
    pub fn set(&mut self, range: Range<usize>, mark: Mark, on: bool) {
        if range.is_empty() {
            return;
        }
        let changed: Vec<_> = self.pieces(range.clone()).into_iter().map(|(r, m)| (r, m.with(mark, on))).collect();
        let mut out = Vec::with_capacity(self.0.len() + changed.len());
        for (r, m) in self.0.drain(..) {
            if r.start < range.start {
                out.push((r.start..r.end.min(range.start), m));
            }
            if r.end > range.end {
                out.push((r.start.max(range.end)..r.end, m));
            }
        }
        out.extend(changed);
        self.0 = out;
        self.tidy();
    }

    /// Like the B button: off when the whole range has the mark, on otherwise.
    pub fn toggle(&mut self, range: Range<usize>, mark: Mark) {
        let on = !self.all(range.clone(), mark);
        self.set(range, mark, on);
    }

    /// The whole text (`len` bytes) as (length, marks) pieces, for drawing.
    pub fn runs(&self, len: usize) -> Vec<(usize, Marks)> {
        self.pieces(0..len).into_iter().map(|(r, m)| (r.len(), m)).collect()
    }

    fn tidy(&mut self) {
        self.0.retain(|(r, m)| !r.is_empty() && !m.is_plain());
        self.0.sort_by_key(|(r, _)| r.start);
        let mut out: Vec<(Range<usize>, Marks)> = Vec::with_capacity(self.0.len());
        for (r, m) in self.0.drain(..) {
            match out.last_mut() {
                Some((last, marks)) if last.end == r.start && *marks == m => last.end = r.end,
                _ => out.push((r, m)),
            }
        }
        self.0 = out;
    }

    /// (start, end, bits) per marked range: how a draft stores it.
    pub fn to_saved(&self) -> Vec<(usize, usize, u8)> {
        self.0.iter().map(|(r, m)| (r.start, r.end, m.bits())).collect()
    }

    /// Read what a draft stored. Ranges that do not fit `text` are left out.
    pub fn from_saved(saved: &[(usize, usize, u8)], text: &str) -> Self {
        let mut spans = Self::default();
        let mut at = 0;
        for &(start, end, bits) in saved {
            let fits = start >= at && start < end && end <= text.len();
            if fits && text.is_char_boundary(start) && text.is_char_boundary(end) {
                spans.0.push((start..end, Marks::from_bits(bits)));
                at = end;
            }
        }
        spans.tidy();
        spans
    }
}

/// Byte ranges of each hard line (split on `\n`), newline excluded.
pub fn line_ranges(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if c == '\n' {
            out.push(start..i);
            start = i + 1;
        }
    }
    out.push(start..text.len());
    out
}

/// Words of a mail that are a link: where they stand, in bytes, and the address.
pub type Link = (Range<usize>, String);

/// What links of a written mail may open. The words are checked again here, because an
/// address like `javascript:` must never go out.
pub fn is_link_address(address: &str) -> bool {
    let lower = address.to_ascii_lowercase();
    let known = ["https://", "http://", "mailto:"].iter().find_map(|s| lower.strip_prefix(s));
    known.is_some_and(|rest| !rest.is_empty()) && !address.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// The plain version of a mail with links: the address stands behind the words,
/// unless the words are the address already.
pub fn with_addresses(text: &str, links: &[Link]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (range, address) in links {
        out.push_str(&text[at..range.end]);
        at = range.end;
        let bare = |s: &str| {
            let s = s.trim().trim_end_matches('/');
            ["https://", "http://", "mailto:"].iter().find_map(|p| s.strip_prefix(p)).unwrap_or(s).to_string()
        };
        if bare(&text[range.clone()]) != bare(address) {
            out.push_str(&format!(" <{}>", address.strip_prefix("mailto:").unwrap_or(address)));
        }
    }
    out.push_str(&text[at..]);
    out
}

/// What a line is in front: a list item or a quoted line, and how long that start is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    Plain,
    Bullet(usize),
    Number(usize, u32),
    Quote(usize),
}

fn start_of(line: &str) -> Start {
    if let Some(rest) = line.strip_prefix('>') {
        return Start::Quote(1 + usize::from(rest.starts_with(' ')));
    }
    if line.starts_with(BULLET) {
        return Start::Bullet(BULLET.len());
    }
    if line.starts_with("- ") || line.starts_with("* ") {
        return Start::Bullet(2);
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=3).contains(&digits) && (line[digits..].starts_with(". ") || line[digits..].starts_with(") ")) {
        return Start::Number(digits + 2, line[..digits].parse().unwrap_or(1));
    }
    Start::Plain
}

/// The list start of a line ("• ", "- ", "3. "), for the editor: its length and,
/// for a numbered line, the number.
pub fn list_start(line: &str) -> Option<(usize, Option<u32>)> {
    match start_of(line) {
        Start::Bullet(len) => Some((len, None)),
        Start::Number(len, n) => Some((len, Some(n))),
        _ => None,
    }
}

/// A mail goes out with an HTML version when it has marks, links or a list made with the List button.
pub fn wants_html(text: &str, spans: &Spans, links: &[Link]) -> bool {
    !spans.is_empty() || !links.is_empty() || text.split('\n').any(|line| line.starts_with(BULLET))
}

const QUOTE_STYLE: &str = "margin:0 0 0 .8ex;border-left:2px solid #ccc;padding-left:1ex";
/// Deepest `>` quote nesting rendered as nested `<blockquote>` tags; deeper lines stay plain
/// so a crafted reply with thousands of leading `>` cannot overflow the stack.
const MAX_QUOTE_DEPTH: usize = 32;

/// The HTML version of a written mail. The links stand in order and do not overlap.
pub fn to_html(text: &str, spans: &Spans, links: &[Link]) -> String {
    let lines = line_ranges(text);
    let mut out = String::with_capacity(text.len() * 2 + 200);
    out.push_str("<html><body><div style=\"font-family:Calibri,'Segoe UI',Arial,sans-serif;font-size:11pt\">");
    blocks(text, spans, links, &lines, 0, &mut out);
    out.push_str("</div></body></html>");
    out
}

fn blocks(text: &str, spans: &Spans, links: &[Link], lines: &[Range<usize>], depth: usize, out: &mut String) {
    let start = |ix: usize| match start_of(&text[lines[ix].clone()]) {
        Start::Quote(_) if depth >= MAX_QUOTE_DEPTH => Start::Plain,
        other => other,
    };
    let mut ix = 0;
    while ix < lines.len() {
        let mut end = ix + 1;
        match start(ix) {
            Start::Quote(_) => {
                while end < lines.len() && matches!(start(end), Start::Quote(_)) {
                    end += 1;
                }
                let inner: Vec<Range<usize>> = lines[ix..end]
                    .iter()
                    .map(|r| match start_of(&text[r.clone()]) {
                        Start::Quote(len) => r.start + len..r.end,
                        _ => r.clone(),
                    })
                    .collect();
                out.push_str(&format!("<blockquote style=\"{QUOTE_STYLE}\">"));
                blocks(text, spans, links, &inner, depth + 1, out);
                out.push_str("</blockquote>");
            }
            Start::Bullet(_) => {
                while end < lines.len() && matches!(start(end), Start::Bullet(_)) {
                    end += 1;
                }
                out.push_str("<ul>");
                items(text, spans, links, &lines[ix..end], out);
                out.push_str("</ul>");
            }
            Start::Number(_, first) => {
                while end < lines.len() && matches!(start(end), Start::Number(..)) {
                    end += 1;
                }
                if first == 1 {
                    out.push_str("<ol>");
                } else {
                    out.push_str(&format!("<ol start=\"{first}\">"));
                }
                items(text, spans, links, &lines[ix..end], out);
                out.push_str("</ol>");
            }
            Start::Plain if lines[ix].is_empty() => out.push_str("<div><br></div>"),
            Start::Plain => {
                out.push_str("<div>");
                inline(text, spans, links, lines[ix].clone(), out);
                out.push_str("</div>");
            }
        }
        ix = end;
    }
}

fn items(text: &str, spans: &Spans, links: &[Link], lines: &[Range<usize>], out: &mut String) {
    let mut next = None;
    for r in lines {
        let skip = match start_of(&text[r.clone()]) {
            Start::Number(len, n) => {
                if next.is_some_and(|expected| expected != n) {
                    out.push_str(&format!("<li value=\"{n}\">"));
                } else {
                    out.push_str("<li>");
                }
                next = Some(n + 1);
                len
            }
            Start::Bullet(len) => {
                out.push_str("<li>");
                len
            }
            _ => continue,
        };
        inline(text, spans, links, r.start + skip..r.end, out);
        out.push_str("</li>");
    }
}

/// Web addresses in a line, as byte ranges of the line.
fn typed_addresses(line: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(found) = line[from..].find("http") {
        let start = from + found;
        let rest = &line[start..];
        let at_word = start == 0 || !line[..start].chars().next_back().is_some_and(char::is_alphanumeric);
        if !at_word || !(rest.starts_with("http://") || rest.starts_with("https://")) {
            from = start + 4;
            continue;
        }
        let len = rest.find(|c: char| c.is_whitespace() || "<>\"".contains(c)).unwrap_or(rest.len());
        let link = rest[..len].trim_end_matches(|c: char| ".,;:!?)'".contains(c));
        if link.len() > "https://".len() {
            out.push(start..start + link.len());
        }
        from = start + len.max(4);
    }
    out
}

fn escape(piece: &str, after_space: &mut bool, out: &mut String) {
    for c in piece.chars() {
        let space = matches!(c, ' ' | '\t');
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&nbsp;&nbsp;&nbsp; "),
            // HTML folds spaces: every second one in a row is made a fixed space.
            ' ' if *after_space => out.push_str("&nbsp;"),
            c => out.push(c),
        }
        *after_space = space && !*after_space;
    }
}

fn inline(text: &str, spans: &Spans, links: &[Link], range: Range<usize>, out: &mut String) {
    let line = &text[range.clone()];
    // The part of each link that stands on this line, then the addresses that were just typed.
    let mut here: Vec<(Range<usize>, &str)> = links
        .iter()
        .map(|(r, address)| (r.start.max(range.start)..r.end.min(range.end), address.as_str()))
        .filter(|(r, _)| !r.is_empty())
        .collect();
    let chosen = here.len();
    for l in typed_addresses(line) {
        let l = range.start + l.start..range.start + l.end;
        if !here[..chosen].iter().any(|(r, _)| r.start < l.end && l.start < r.end) {
            here.push((l.clone(), &text[l]));
        }
    }
    let pieces = spans.pieces(range.clone());
    let mut cuts: BTreeSet<usize> = pieces.iter().flat_map(|(r, _)| [r.start, r.end]).collect();
    cuts.extend(here.iter().flat_map(|(l, _)| [l.start, l.end]));
    cuts.insert(range.start);
    cuts.insert(range.end);
    let cuts: Vec<usize> = cuts.into_iter().collect();
    // A space at the start of a line would be dropped too.
    let mut after_space = true;
    for pair in cuts.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if let Some((_, address)) = here.iter().find(|(l, _)| l.start == a) {
            out.push_str("<a href=\"");
            escape(address, &mut false, out);
            out.push_str("\">");
        }
        let marks = spans.at(a);
        for (on, tag) in [(marks.bold, "<b>"), (marks.italic, "<i>"), (marks.underline, "<u>")] {
            if on {
                out.push_str(tag);
            }
        }
        escape(&text[a..b], &mut after_space, out);
        for (on, tag) in [(marks.underline, "</u>"), (marks.italic, "</i>"), (marks.bold, "</b>")] {
            if on {
                out.push_str(tag);
            }
        }
        if here.iter().any(|(l, _)| l.end == b) {
            out.push_str("</a>");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(list: &[(usize, usize, Mark)]) -> Spans {
        let mut s = Spans::default();
        for (start, end, m) in list {
            s.set(*start..*end, *m, true);
        }
        s
    }

    const B: Marks = Marks { bold: true, italic: false, underline: false };

    #[test]
    fn marking_twice_takes_the_mark_off_again() {
        let mut s = Spans::default();
        s.toggle(2..6, Mark::Bold);
        assert_eq!(s.to_saved(), vec![(2, 6, 1)]);
        // Only part of the range is bold: the button makes all of it bold first.
        s.toggle(4..9, Mark::Bold);
        assert_eq!(s.to_saved(), vec![(2, 9, 1)]);
        s.toggle(2..9, Mark::Bold);
        assert!(s.is_empty());
    }

    #[test]
    fn marks_can_overlap_and_are_kept_apart() {
        let s = spans(&[(0, 6, Mark::Bold), (3, 9, Mark::Italic)]);
        assert_eq!(s.to_saved(), vec![(0, 3, 1), (3, 6, 3), (6, 9, 2)]);
        assert_eq!(s.at(4), Marks { bold: true, italic: true, underline: false });
        assert_eq!(s.common(0..9), Marks::default());
        assert_eq!(s.common(3..6), Marks { bold: true, italic: true, underline: false });
        assert_eq!(s.runs(11), vec![(3, B), (3, s.at(4)), (3, s.at(7)), (2, Marks::default())]);
    }

    #[test]
    fn marks_move_along_when_text_is_typed_or_deleted() {
        // "one TWO three" with TWO bold.
        let mut s = spans(&[(4, 7, Mark::Bold)]);
        // Typing plain text in front moves it.
        s.edit(0..0, 2, Marks::default());
        assert_eq!(s.to_saved(), vec![(6, 9, 1)]);
        // Typing bold text right behind makes it longer.
        s.edit(9..9, 1, B);
        assert_eq!(s.to_saved(), vec![(6, 10, 1)]);
        // Plain text typed in the middle splits it.
        s.edit(8..8, 3, Marks::default());
        assert_eq!(s.to_saved(), vec![(6, 8, 1), (11, 13, 1)]);
        // Deleting over an edge keeps what is left; the halves meet again.
        s.edit(7..12, 0, Marks::default());
        assert_eq!(s.to_saved(), vec![(6, 8, 1)]);
        // Deleting everything leaves nothing.
        s.edit(0..20, 0, Marks::default());
        assert!(s.is_empty());
    }

    #[test]
    fn what_a_draft_stored_is_read_back_and_bad_ranges_are_dropped() {
        let s = spans(&[(0, 2, Mark::Bold), (4, 6, Mark::Underline)]);
        assert_eq!(Spans::from_saved(&s.to_saved(), "abcdefgh"), s);
        // Past the end of the text, inside a letter, or out of order.
        let odd = [(0, 2, 1), (1, 3, 2), (4, 99, 1), (5, 6, 4)];
        assert_eq!(Spans::from_saved(&odd, "abcdéf").to_saved(), vec![(0, 2, 1)]);
    }

    #[test]
    fn plain_text_needs_no_html() {
        assert!(!wants_html("Hello\n- typed dash\n1. one", &Spans::default(), &[]));
        assert!(wants_html("• milk", &Spans::default(), &[]));
        assert!(wants_html("Hello", &spans(&[(0, 2, Mark::Italic)]), &[]));
        assert!(wants_html("Hello", &Spans::default(), &[(0..5, "https://example.org".into())]));
    }

    fn body(html: &str) -> &str {
        let start = html.find("11pt\">").unwrap() + 6;
        &html[start..html.len() - "</div></body></html>".len()]
    }

    #[test]
    fn html_has_the_marks_and_one_block_per_line() {
        let text = "Hi Anna,\n\nthis is important & <urgent>.";
        let s = spans(&[(3, 7, Mark::Bold), (18, 27, Mark::Italic), (18, 27, Mark::Underline)]);
        assert_eq!(
            body(&to_html(text, &s, &[])),
            "<div>Hi <b>Anna</b>,</div><div><br></div>\
             <div>this is <i><u>important</u></i> &amp; &lt;urgent&gt;.</div>"
        );
    }

    #[test]
    fn html_lists_quotes_and_links() {
        let text = "Buy:\n• milk\n• bread\n1. first\n2. second\nSee https://example.org/a?b=1&c=2.\n> old\n> > older";
        let html = to_html(text, &Spans::default(), &[]);
        assert_eq!(
            body(&html),
            "<div>Buy:</div><ul><li>milk</li><li>bread</li></ul><ol><li>first</li><li>second</li></ol>\
             <div>See <a href=\"https://example.org/a?b=1&amp;c=2\">https://example.org/a?b=1&amp;c=2</a>.</div>\
             <blockquote style=\"margin:0 0 0 .8ex;border-left:2px solid #ccc;padding-left:1ex\"><div>old</div>\
             <blockquote style=\"margin:0 0 0 .8ex;border-left:2px solid #ccc;padding-left:1ex\"><div>older</div>\
             </blockquote></blockquote>"
        );
    }

    #[test]
    fn html_keeps_the_numbers_the_writer_chose() {
        let text = "1. first\n5. fifth\n6. sixth\n2. second";
        let html = to_html(text, &spans(&[(3, 8, Mark::Bold)]), &[]);
        assert_eq!(
            body(&html),
            "<ol><li><b>first</b></li><li value=\"5\">fifth</li><li>sixth</li><li value=\"2\">second</li></ol>"
        );
    }

    #[test]
    fn html_keeps_rows_of_spaces_and_marks_inside_links() {
        let text = "a  b   c\n  in\nhttps://x.example/long";
        let s = spans(&[(22, 25, Mark::Bold)]);
        assert_eq!(
            body(&to_html(text, &s, &[])),
            "<div>a &nbsp;b &nbsp; c</div><div>&nbsp; in</div>\
             <div><a href=\"https://x.example/long\">https://<b>x.e</b>xample/long</a></div>"
        );
    }

    #[test]
    fn words_can_be_a_link() {
        let text = "• see the route\nor https://x.example/a";
        let links = vec![(10..15 + 2, "https://example.org/r?a=1&b=\"2".to_string())];
        assert_eq!(&text[10..17], "e route");
        assert_eq!(
            body(&to_html(text, &spans(&[(12, 17, Mark::Bold)]), &links)),
            "<ul><li>see th<a href=\"https://example.org/r?a=1&amp;b=&quot;2\">e <b>route</b></a></li></ul>\
             <div>or <a href=\"https://x.example/a\">https://x.example/a</a></div>"
        );
        // An address that was typed inside a chosen link stays part of that link.
        let html = to_html("https://a.example", &Spans::default(), &[(0..17, "https://b.example".into())]);
        assert_eq!(body(&html), "<div><a href=\"https://b.example\">https://a.example</a></div>");
    }

    #[test]
    fn the_plain_version_says_where_a_link_goes() {
        let links = [(4..9, "https://example.org/r".to_string()), (13..24, "https://example.org/".to_string())];
        assert_eq!(
            with_addresses("the route or example.org.", &links),
            "the route <https://example.org/r> or example.org."
        );
        assert_eq!(with_addresses("Anna", &[(0..4, "mailto:anna@example.org".into())]), "Anna <anna@example.org>");
    }

    #[test]
    fn only_web_and_mail_addresses_can_be_a_link() {
        for good in ["https://example.org", "HTTP://example.org/a", "mailto:anna@example.org"] {
            assert!(is_link_address(good), "{good}");
        }
        for bad in ["javascript:alert(1)", "file:///etc/passwd", "https://", "https://a b", "example.org", ""] {
            assert!(!is_link_address(bad), "{bad}");
        }
    }

    #[test]
    fn list_starts_are_recognised() {
        assert_eq!(list_start("• milk"), Some((BULLET.len(), None)));
        assert_eq!(list_start("- milk"), Some((2, None)));
        assert_eq!(list_start("12. twelve"), Some((4, Some(12))));
        assert_eq!(list_start("2024. a year"), None);
        assert_eq!(list_start("-no space"), None);
        assert_eq!(list_start("> quote"), None);
    }

    /// What goes out is what comes back: the HTML, sent and read by this program
    /// again (the Sent folder), shows the same words with the same marks.
    #[test]
    fn a_written_mail_reads_back_with_its_marks_lists_and_quotes() {
        let text = "Hello world!\n\n• milk\n• bread\n\n> you wrote this\nhttps://example.org/x";
        let s = spans(&[(6, 11, Mark::Bold), (18, 22, Mark::Italic)]);
        let draft = rustle_domain::OutgoingDraft {
            to: vec!["anna@example.be".into()],
            subject: "Plans".into(),
            body: text.into(),
            html: Some(to_html(text, &s, &[])),
            ..Default::default()
        };
        let raw = crate::smtp::compose("Me", "me@example.com", &draft, &[]).unwrap().message.formatted();
        let back = crate::mime::parse_body(&raw);
        assert!(back.from_html);
        let lines: Vec<(String, u8)> =
            back.lines.iter().filter(|l| !l.is_blank()).map(|l| (l.text(), l.quote)).collect();
        let shown: Vec<(&str, u8)> = lines.iter().map(|(t, q)| (t.trim(), *q)).collect();
        assert_eq!(shown[0], ("Hello world!", 0));
        assert!(shown[1].0.ends_with("milk") && shown[2].0.ends_with("bread"), "{shown:?}");
        assert_eq!(shown[3], ("you wrote this", 1));
        assert_eq!(shown[4], ("https://example.org/x", 0));
        let bold: Vec<&str> =
            back.lines.iter().flat_map(|l| &l.spans).filter(|p| p.bold).map(|p| p.text.as_str()).collect();
        let italic: Vec<&str> =
            back.lines.iter().flat_map(|l| &l.spans).filter(|p| p.italic).map(|p| p.text.as_str()).collect();
        assert_eq!((bold, italic), (vec!["world"], vec!["milk"]));
        let link = back.lines.iter().flat_map(|l| &l.spans).find_map(|p| p.link.clone());
        assert_eq!(link.as_deref(), Some("https://example.org/x"));
    }

    #[test]
    fn deeply_nested_quotes_do_not_overflow_stack() {
        let deep = format!("{} hello", ">".repeat(10_000));
        let html = to_html(&deep, &Spans::default(), &[]);
        assert!(html.contains("hello"));
        assert_eq!(html.matches("<blockquote").count(), MAX_QUOTE_DEPTH);
    }
}
