//! Text marked with the mouse in the reading pane, and what "copy" puts on the clipboard.
//! No GPUI types here, so it is easy to test.

use rustle_domain::BodyLine;
use std::ops::Range;

/// A place in the open mail: a line of the body and a byte offset in that line's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub line: usize,
    pub offset: usize,
}

/// From where the mouse went down (`anchor`) to where it is now (`head`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSelection {
    pub anchor: TextPos,
    pub head: TextPos,
}

impl TextSelection {
    pub fn at(pos: TextPos) -> Self {
        Self { anchor: pos, head: pos }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    fn ordered(&self) -> (TextPos, TextPos) {
        if self.anchor <= self.head { (self.anchor, self.head) } else { (self.head, self.anchor) }
    }

    /// The marked bytes of one line that is `len` bytes long.
    pub fn in_line(&self, line: usize, len: usize) -> Option<Range<usize>> {
        let (start, end) = self.ordered();
        if self.is_empty() || line < start.line || line > end.line {
            return None;
        }
        let from = if line == start.line { start.offset.min(len) } else { 0 };
        let to = if line == end.line { end.offset.min(len) } else { len };
        (from < to).then_some(from..to)
    }

    /// The marked text, one body line per text line.
    pub fn text(&self, lines: &[BodyLine]) -> String {
        let (start, end) = self.ordered();
        let mut out = String::new();
        for (ix, line) in lines.iter().enumerate().skip(start.line) {
            if ix > end.line {
                break;
            }
            if ix > start.line {
                out.push('\n');
            }
            let text = line_text(line);
            let from = if ix == start.line { text.floor_char_boundary(start.offset.min(text.len())) } else { 0 };
            let to = if ix == end.line { text.floor_char_boundary(end.offset.min(text.len())) } else { text.len() };
            if from < to {
                out.push_str(&text[from..to]);
            }
        }
        out
    }
}

/// What a body line holds as plain text. A picture counts as an empty line.
fn line_text(line: &BodyLine) -> String {
    if line.image.is_some() || line.is_blank() { String::new() } else { line.text() }
}

/// The whole mail as shown, for "copy" with nothing marked.
pub fn whole_text(lines: &[BodyLine]) -> String {
    let text = lines.iter().map(line_text).collect::<Vec<_>>().join("\n");
    text.trim_matches('\n').to_string()
}

/// The word around `offset` (double click). Between words it gives the one character there.
pub fn word_at(text: &str, offset: usize) -> Range<usize> {
    let offset = text.floor_char_boundary(offset.min(text.len()));
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '\'';
    let Some(here) = text[offset..].chars().next().or_else(|| text[..offset].chars().next_back()) else {
        return 0..0;
    };
    let offset = if offset == text.len() { offset - here.len_utf8() } else { offset };
    if !is_word(here) {
        return offset..offset + here.len_utf8();
    }
    let start = text[..offset].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(offset, |(i, _)| i);
    let end = text[offset..].char_indices().find(|(_, c)| !is_word(*c)).map_or(text.len(), |(i, _)| offset + i);
    start..end
}

/// Cut `range` into the parts before, inside and after the marked bytes. Empty parts are left out.
pub fn split_by(range: Range<usize>, marked: Option<&Range<usize>>) -> Vec<(Range<usize>, bool)> {
    let Some(m) = marked.filter(|m| m.start < range.end && m.end > range.start) else {
        return vec![(range, false)];
    };
    let from = m.start.max(range.start);
    let to = m.end.min(range.end);
    [(range.start..from, false), (from..to, true), (to..range.end, false)]
        .into_iter()
        .filter(|(r, _)| !r.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustle_domain::{BodyImage, Span};

    fn line(text: &str) -> BodyLine {
        BodyLine { spans: vec![Span { text: text.into(), ..Default::default() }], ..Default::default() }
    }

    fn pos(line: usize, offset: usize) -> TextPos {
        TextPos { line, offset }
    }

    fn sel(a: TextPos, b: TextPos) -> TextSelection {
        TextSelection { anchor: a, head: b }
    }

    #[test]
    fn part_of_one_line_is_copied() {
        let lines = vec![line("Hello there, Jan")];
        assert_eq!(sel(pos(0, 6), pos(0, 11)).text(&lines), "there");
        assert_eq!(sel(pos(0, 11), pos(0, 6)).text(&lines), "there", "dragging backwards gives the same");
        assert_eq!(sel(pos(0, 3), pos(0, 3)).text(&lines), "");
    }

    #[test]
    fn several_lines_keep_their_line_breaks() {
        let lines = vec![line("First line"), BodyLine::default(), line("Second line"), line("Third")];
        assert_eq!(sel(pos(0, 6), pos(2, 6)).text(&lines), "line\n\nSecond");
        assert_eq!(sel(pos(3, 2), pos(0, 0)).text(&lines), "First line\n\nSecond line\nTh");
    }

    #[test]
    fn offsets_past_the_end_or_inside_a_letter_are_safe() {
        let lines = vec![line("café au lait")];
        assert_eq!(sel(pos(0, 0), pos(0, 400)).text(&lines), "café au lait");
        // Byte 4 is in the middle of "é".
        assert_eq!(sel(pos(0, 0), pos(0, 4)).text(&lines), "caf");
        assert_eq!(sel(pos(0, 0), pos(9, 0)).text(&lines), "café au lait", "lines that are gone are skipped");
    }

    #[test]
    fn the_whole_mail_is_copied_without_pictures() {
        let picture =
            BodyLine { image: Some(BodyImage { src: "cid:x".into(), ..Default::default() }), ..Default::default() };
        let lines = vec![BodyLine::default(), line("Hi"), picture, line("Bye"), BodyLine::default()];
        assert_eq!(whole_text(&lines), "Hi\n\nBye");
    }

    #[test]
    fn marked_part_of_a_line() {
        let s = sel(pos(1, 4), pos(3, 2));
        assert_eq!(s.in_line(0, 10), None);
        assert_eq!(s.in_line(1, 10), Some(4..10));
        assert_eq!(s.in_line(2, 10), Some(0..10));
        assert_eq!(s.in_line(3, 10), Some(0..2));
        assert_eq!(s.in_line(4, 10), None);
        assert_eq!(s.in_line(1, 3), None, "the line is shorter than where the marking starts");
        assert_eq!(sel(pos(1, 4), pos(1, 4)).in_line(1, 10), None);
    }

    #[test]
    fn double_click_finds_the_word() {
        let text = "Order nr. 2026_17 isn't ready";
        assert_eq!(&text[word_at(text, 1)], "Order");
        assert_eq!(&text[word_at(text, 12)], "2026_17");
        assert_eq!(&text[word_at(text, 20)], "isn't");
        assert_eq!(&text[word_at(text, 8)], ".");
        assert_eq!(&text[word_at(text, text.len())], "ready", "a click after the last letter");
        assert_eq!(word_at("", 0), 0..0);
        assert_eq!(&"één twee"[word_at("één twee", 1)], "één");
    }

    #[test]
    fn styled_runs_are_cut_at_the_marking() {
        assert_eq!(split_by(0..10, None), vec![(0..10, false)]);
        assert_eq!(split_by(0..10, Some(&(20..30))), vec![(0..10, false)]);
        assert_eq!(split_by(0..10, Some(&(3..6))), vec![(0..3, false), (3..6, true), (6..10, false)]);
        assert_eq!(split_by(5..10, Some(&(0..7))), vec![(5..7, true), (7..10, false)]);
        assert_eq!(split_by(5..10, Some(&(0..30))), vec![(5..10, true)]);
    }
}
