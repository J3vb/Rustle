//! Editing helpers shared by the one-line field ([`crate::input`]) and the mail
//! editor ([`crate::textarea`]): moving by word, the word under a double-click,
//! and undo / redo.

use std::ops::Range;
use std::time::{Duration, Instant};

/// What a letter is, for jumping by word: a run of one kind is one step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Word,
    Punct,
    Space,
    Newline,
}

fn kind(c: char) -> Kind {
    match c {
        '\n' => Kind::Newline,
        c if c.is_whitespace() => Kind::Space,
        // "zo'n", "don't": an apostrophe inside a word keeps it one word.
        c if c.is_alphanumeric() || matches!(c, '_' | '\'' | '\u{2019}') => Kind::Word,
        _ => Kind::Punct,
    }
}

/// Ctrl+Left: the start of the word before `offset`. Spaces in between are
/// skipped; a line break is a stop of its own.
pub fn word_left(text: &str, offset: usize) -> usize {
    let mut chars = text[..offset].char_indices().rev().peekable();
    let mut at = offset;
    while let Some(&(i, c)) = chars.peek() {
        if kind(c) != Kind::Space {
            break;
        }
        at = i;
        chars.next();
    }
    let Some(&(i, c)) = chars.peek() else { return at };
    let k = kind(c);
    if k == Kind::Newline {
        // First the start of this line, then the end of the line above.
        return if at != offset { at } else { i };
    }
    while let Some(&(i, c)) = chars.peek() {
        if kind(c) != k {
            break;
        }
        at = i;
        chars.next();
    }
    at
}

/// Ctrl+Right: the start of the next word, like Windows: past the rest of this
/// word and the spaces behind it. A line break is a stop of its own.
pub fn word_right(text: &str, offset: usize) -> usize {
    let mut chars = text[offset..].char_indices().map(|(i, c)| (offset + i, c)).peekable();
    let Some(&(first, c)) = chars.peek() else { return text.len() };
    let k = kind(c);
    if k == Kind::Newline {
        return first + 1;
    }
    let mut at = first;
    if k != Kind::Space {
        while let Some(&(i, c)) = chars.peek() {
            if kind(c) != k {
                break;
            }
            at = i + c.len_utf8();
            chars.next();
        }
    }
    while let Some(&(i, c)) = chars.peek() {
        if kind(c) != Kind::Space {
            break;
        }
        at = i + c.len_utf8();
        chars.next();
    }
    at
}

/// Double-click: the word (or run of spaces or punctuation) at `offset`. At the
/// end of a line it is the word before it.
pub fn word_at(text: &str, offset: usize) -> Range<usize> {
    let (c, at) = match text[offset..].chars().next().filter(|c| *c != '\n') {
        Some(c) => (c, offset),
        None => match text[..offset].chars().next_back() {
            Some(c) if c != '\n' => (c, offset - c.len_utf8()),
            _ => return offset..offset,
        },
    };
    let k = kind(c);
    let start = text[..at].char_indices().rev().take_while(|(_, c)| kind(*c) == k).last().map_or(at, |(i, _)| i);
    let end =
        text[at..].char_indices().take_while(|(_, c)| kind(*c) == k).last().map_or(at, |(i, c)| at + i + c.len_utf8());
    start..end
}

/// Triple-click: the hard line at `offset`, without its line break.
pub fn line_at(text: &str, offset: usize) -> Range<usize> {
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    start..end
}

/// What a change was, so Ctrl+Z can undo typing a word at a time instead of a
/// letter at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    /// One letter typed.
    Typing,
    /// One space typed: it starts a new step, the word after it joins that step.
    TypingSpace,
    /// Backspace or Delete on one letter.
    Deleting,
    /// Anything else (paste, cut, Enter, a selection replaced, bold, a list):
    /// always a step of its own.
    Other,
}

impl Edit {
    /// What typing `text` over an empty selection is.
    pub fn typed(text: &str) -> Self {
        let mut chars = text.chars();
        match (chars.next(), chars.next()) {
            (Some('\n'), None) => Edit::Other,
            (Some(c), None) if c.is_whitespace() => Edit::TypingSpace,
            (Some(_), None) => Edit::Typing,
            _ => Edit::Other,
        }
    }

    fn joins(self, before: Edit) -> bool {
        matches!(
            (before, self),
            (Edit::Typing, Edit::Typing)
                | (Edit::TypingSpace, Edit::TypingSpace | Edit::Typing)
                | (Edit::Deleting, Edit::Deleting)
        )
    }
}

/// Steps kept for Ctrl+Z.
const LIMIT: usize = 300;
/// A pause this long after typing starts a new step.
const PAUSE: Duration = Duration::from_millis(1500);

/// Undo and redo for a text field. `S` is everything a step brings back: the
/// text, the cursor and, in the mail editor, bold and italic.
#[derive(Debug)]
pub struct History<S> {
    undo: Vec<S>,
    redo: Vec<S>,
    /// The last change: its kind, the cursor after it and when it was made.
    last: Option<(Edit, usize, Instant)>,
}

impl<S> Default for History<S> {
    fn default() -> Self {
        Self { undo: Vec::new(), redo: Vec::new(), last: None }
    }
}

impl<S> History<S> {
    /// Call before a change with the state as it is now. `cursor` is where the
    /// cursor stands before the change, `after` where it will stand after it.
    /// Typing that goes on where the last typing stopped joins its step.
    pub fn record(&mut self, before: S, edit: Edit, cursor: usize, after: usize, now: Instant) {
        let joins = matches!(self.last, Some((kind, at, when))
            if edit.joins(kind) && at == cursor && now.saturating_duration_since(when) < PAUSE);
        if !joins {
            self.undo.push(before);
            if self.undo.len() > LIMIT {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.last = Some((edit, after, now));
    }

    /// The state before the last step, if there is one. `now` goes on the redo list.
    pub fn undo(&mut self, now: S) -> Option<S> {
        let before = self.undo.pop()?;
        self.redo.push(now);
        self.last = None;
        Some(before)
    }

    /// The state the last undo took away, if there is one.
    pub fn redo(&mut self, now: S) -> Option<S> {
        let after = self.redo.pop()?;
        self.undo.push(now);
        self.last = None;
        Some(after)
    }

    /// Forget everything: the text was replaced from outside (a draft opened, a reply started).
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.last = None;
    }

    #[cfg(test)]
    pub fn steps(&self) -> (usize, usize) {
        (self.undo.len(), self.redo.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_left_and_right_jump_by_word_like_windows() {
        let t = "Hello, wereld  en zo'n café";
        assert_eq!(word_right(t, 0), 5, "to the comma");
        assert_eq!(word_right(t, 5), 7, "past the comma and its space");
        assert_eq!(word_right(t, 7), 15, "past the word and both spaces");
        assert_eq!(word_right(t, 18), 23, "zo'n is one word");
        assert_eq!(word_right(t, 23), t.len(), "café with its accent");
        assert_eq!(word_left(t, t.len()), 23);
        assert_eq!(word_left(t, 23), 18);
        assert_eq!(word_left(t, 15), 7, "spaces are skipped");
        assert_eq!(word_left(t, 7), 5, "the comma is a stop");
        assert_eq!(word_left(t, 5), 0);
        assert_eq!(word_left(t, 0), 0);
        assert_eq!(word_right(t, t.len()), t.len());
    }

    #[test]
    fn a_line_break_is_a_stop_of_its_own() {
        let t = "one\n  two";
        assert_eq!(word_right(t, 0), 3, "to the end of the line");
        assert_eq!(word_right(t, 3), 4, "over the line break");
        assert_eq!(word_right(t, 4), 6, "over the spaces in front of the word");
        assert_eq!(word_left(t, 6), 4, "back to the start of the line first");
        assert_eq!(word_left(t, 4), 3, "then to the end of the line above");
        assert_eq!(word_left(t, 3), 0);
    }

    #[test]
    fn double_click_takes_the_word_and_triple_click_the_line() {
        let t = "Dag Jan,\nhoe gaat het?";
        assert_eq!(&t[word_at(t, 5)], "Jan");
        assert_eq!(&t[word_at(t, 4)], "Jan", "on its first letter");
        assert_eq!(&t[word_at(t, 7)], ",");
        assert_eq!(&t[word_at(t, 8)], ",", "at the end of the line: the thing before it");
        assert_eq!(&t[word_at(t, 3)], " ");
        assert_eq!(word_at("", 0), 0..0);
        assert_eq!(&t[line_at(t, 12)], "hoe gaat het?");
        assert_eq!(&t[line_at(t, 2)], "Dag Jan,");
    }

    #[test]
    fn typing_is_undone_a_word_at_a_time() {
        let mut h = History::default();
        let now = Instant::now();
        let mut text = String::new();
        for (i, c) in "hi you".chars().enumerate() {
            h.record(text.clone(), Edit::typed(&c.to_string()), i, i + 1, now);
            text.push(c);
        }
        assert_eq!(h.steps(), (2, 0), "\"hi\" and \" you\"");
        let back = h.undo(text.clone()).unwrap();
        assert_eq!(back, "hi");
        assert_eq!(h.undo(back.clone()).unwrap(), "");
        assert_eq!(h.undo(String::new()), None);
        assert_eq!(h.redo(String::new()).unwrap(), "hi");
        assert_eq!(h.redo("hi".into()).unwrap(), "hi you");
        assert_eq!(h.redo("hi you".into()), None);
    }

    #[test]
    fn a_pause_a_moved_cursor_or_another_kind_of_change_starts_a_new_step() {
        let mut h = History::default();
        let t0 = Instant::now();
        h.record("", Edit::Typing, 0, 1, t0);
        h.record("a", Edit::Typing, 1, 2, t0 + Duration::from_secs(2));
        assert_eq!(h.steps().0, 2, "a pause");
        h.record("ab", Edit::Typing, 0, 1, t0 + Duration::from_secs(2));
        assert_eq!(h.steps().0, 3, "typed somewhere else");
        h.record("xab", Edit::Deleting, 1, 0, t0 + Duration::from_secs(2));
        h.record("ab", Edit::Deleting, 2, 1, t0 + Duration::from_secs(2));
        assert_eq!(h.steps().0, 5, "deleting after typing, then delete at another place");
        h.record("b", Edit::Other, 0, 1, t0 + Duration::from_secs(2));
        h.record("c", Edit::Other, 1, 2, t0 + Duration::from_secs(2));
        assert_eq!(h.steps().0, 7, "pastes never join");
        h.record("cd", Edit::Typing, 2, 3, t0 + Duration::from_secs(2));
        h.record("cde", Edit::Typing, 3, 4, t0 + Duration::from_secs(2));
        assert_eq!(h.steps().0, 8);
    }

    #[test]
    fn a_new_change_after_undo_drops_what_redo_had() {
        let mut h = History::default();
        let now = Instant::now();
        h.record(1, Edit::Other, 0, 0, now);
        assert_eq!(h.undo(2), Some(1));
        h.record(1, Edit::Other, 0, 0, now);
        assert_eq!(h.redo(3), None);
    }

    #[test]
    fn only_the_newest_steps_are_kept() {
        let mut h = History::default();
        let now = Instant::now();
        for i in 0..LIMIT + 10 {
            h.record(i, Edit::Other, 0, 0, now);
        }
        assert_eq!(h.steps().0, LIMIT);
        let mut oldest = 0;
        while let Some(s) = h.undo(0) {
            oldest = s;
        }
        assert_eq!(oldest, 10);
    }
}
