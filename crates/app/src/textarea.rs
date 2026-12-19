//! A multi-line text editor with soft wrapping, for writing mail.
//!
//! Same editing model as [`crate::input::TextInput`] (also adapted from GPUI's
//! `examples/input.rs`, Apache-2.0), plus newlines, up/down and wrapping.

use std::ops::Range;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, CursorStyle, EventEmitter, FocusHandle, Focusable, KeyBinding, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString, Window, WrappedLine, actions, div, point, px,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::editing::{Edit, History, line_at, word_at, word_left, word_right};
use crate::input::{
    Backspace, Changed, Copy, Cut, Delete, DeleteWordLeft, DeleteWordRight, End, Home, Left, Paste, Redo, Right,
    SelectAll, SelectEnd, SelectHome, SelectLeft, SelectRight, SelectWordLeft, SelectWordRight, Undo, WordLeft,
    WordRight,
};
use crate::rich::{BULLET, Mark, Marks, Spans, list_start};
use crate::theme::{Theme, scaled};

mod element;
mod ime;
mod spell;

use element::AreaElement;

actions!(
    text_area,
    [
        Up,
        Down,
        SelectUp,
        SelectDown,
        TextStart,
        TextEnd,
        SelectToTextStart,
        SelectToTextEnd,
        Newline,
        ToggleBold,
        ToggleItalic,
        ToggleUnderline,
        ToggleList
    ]
);

/// What one undo step brings back: the text, its marks and the selection.
#[derive(Debug, Clone)]
struct Snapshot {
    text: SharedString,
    spans: Spans,
    selected: Range<usize>,
}

/// Line height in pixels at Normal text size and Normal line spacing.
const LINE_HEIGHT: f32 = 20.;
const FONT_SIZE: f32 = 13.;
/// The most text, in bytes, a screen reader gets from one text area.
const READER_TEXT_MAX: usize = 64 * 1024;
/// Ends a text that was cut for the screen reader.
const CUT_NOTE: &str = "\n… (the rest of the text is left out)";

pub fn key_bindings() -> Vec<KeyBinding> {
    let ctx = Some("TextArea");
    vec![
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("up", Up, ctx),
        KeyBinding::new("down", Down, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("shift-up", SelectUp, ctx),
        KeyBinding::new("shift-down", SelectDown, ctx),
        KeyBinding::new("enter", Newline, ctx),
        KeyBinding::new("ctrl-a", SelectAll, ctx),
        KeyBinding::new("ctrl-v", Paste, ctx),
        KeyBinding::new("ctrl-c", Copy, ctx),
        KeyBinding::new("ctrl-x", Cut, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("shift-home", SelectHome, ctx),
        KeyBinding::new("shift-end", SelectEnd, ctx),
        KeyBinding::new("ctrl-home", TextStart, ctx),
        KeyBinding::new("ctrl-end", TextEnd, ctx),
        KeyBinding::new("ctrl-shift-home", SelectToTextStart, ctx),
        KeyBinding::new("ctrl-shift-end", SelectToTextEnd, ctx),
        KeyBinding::new("ctrl-left", WordLeft, ctx),
        KeyBinding::new("ctrl-right", WordRight, ctx),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, ctx),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, ctx),
        KeyBinding::new("ctrl-backspace", DeleteWordLeft, ctx),
        KeyBinding::new("ctrl-delete", DeleteWordRight, ctx),
        KeyBinding::new("ctrl-z", Undo, ctx),
        KeyBinding::new("ctrl-y", Redo, ctx),
        KeyBinding::new("ctrl-shift-z", Redo, ctx),
        KeyBinding::new("ctrl-b", ToggleBold, ctx),
        KeyBinding::new("ctrl-i", ToggleItalic, ctx),
        KeyBinding::new("ctrl-u", ToggleUnderline, ctx),
        KeyBinding::new("ctrl-shift-l", ToggleList, ctx),
    ]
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

pub struct TextArea {
    pub(super) focus_handle: FocusHandle,
    pub(super) content: SharedString,
    /// Which parts of the text are bold, italic or underlined.
    pub(super) spans: Spans,
    /// Marks chosen for the text typed next (B pressed with nothing selected).
    typing: Option<Marks>,
    pub(super) placeholder: SharedString,
    /// What a screen reader calls the field, when the placeholder is not a name.
    name: Option<SharedString>,
    pub(super) selected_range: Range<usize>,
    pub(super) selection_reversed: bool,
    pub(super) marked_range: Option<Range<usize>>,
    /// Wrapped lines from the last paint, with the top y of each.
    pub(super) last_lines: Vec<(WrappedLine, Pixels)>,
    /// The text `last_lines` was shaped for, so stale pre-repaint layouts never index into edited UTF-8.
    pub(super) last_layout_text: SharedString,
    pub(super) last_bounds: Option<Bounds<Pixels>>,
    /// Column to keep when moving up and down.
    pub(super) goal_x: Option<Pixels>,
    is_selecting: bool,
    /// Line height at Normal text size (the Settings screen can widen it).
    pub(super) line_px: f32,
    /// Line height in real pixels at the last paint.
    pub(super) last_lh: Pixels,
    /// Ctrl+Z and Ctrl+Y.
    history: History<Snapshot>,
    /// Misspelled words, when a spell checker is given (see `textarea/spell.rs`).
    spell: Option<spell::Spell>,
    /// Selection and copying still work, but typing, pasting, deleting, and formatting do nothing.
    pub(super) read_only: bool,
}

/// (font size, line height) in real pixels: both grow with the window's text size.
pub(super) fn metrics(line_px: f32, window: &Window) -> (Pixels, Pixels) {
    let k = window.rem_size() / px(16.);
    (px(FONT_SIZE) * k, px(line_px) * k)
}

impl EventEmitter<Changed> for TextArea {}

impl TextArea {
    pub fn new(placeholder: impl Into<SharedString>, tab_index: isize, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_index(tab_index).tab_stop(true),
            content: SharedString::default(),
            spans: Spans::default(),
            typing: None,
            placeholder: placeholder.into(),
            name: None,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_lines: Vec::new(),
            last_layout_text: SharedString::default(),
            last_bounds: None,
            goal_x: None,
            is_selecting: false,
            line_px: LINE_HEIGHT,
            last_lh: px(LINE_HEIGHT),
            history: History::default(),
            spell: None,
            read_only: false,
        }
    }

    /// The name a screen reader says for the field, like the label shown beside it.
    pub fn named(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Keep selection, scrolling and copying working, while ignoring edits.
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    /// The text a screen reader gets. A very long text (the source of a big mail) is cut,
    /// and says so, because the reader gets a fresh copy on every frame.
    fn reader_text(&self) -> SharedString {
        if self.content.len() <= READER_TEXT_MAX {
            return self.content.clone();
        }
        let mut end = READER_TEXT_MAX;
        while !self.content.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}{CUT_NOTE}", &self.content[..end]).into()
    }

    #[cfg(test)]
    pub fn line_px(&self) -> f32 {
        self.line_px
    }

    /// Room between lines, as the line height in pixels at Normal text size.
    pub fn set_line_px(&mut self, line_px: f32, cx: &mut Context<Self>) {
        if self.line_px != line_px {
            self.line_px = line_px;
            cx.notify();
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// Which parts of the text are bold, italic or underlined.
    pub fn spans(&self) -> &Spans {
        &self.spans
    }

    /// Put marks on the text as it is now (a draft opened again). Not a change by the user.
    pub fn set_spans(&mut self, spans: Spans, cx: &mut Context<Self>) {
        self.spans = spans;
        self.typing = None;
        cx.notify();
    }

    /// The marks at the cursor: what the next typed letter gets, or what the
    /// whole selection has. The B, I and U buttons show these.
    pub fn marks_now(&self) -> Marks {
        if !self.selected_range.is_empty() {
            return self.spans.common(self.selected_range.clone());
        }
        self.typing.unwrap_or_else(|| self.marks_for_typing(self.selected_range.start))
    }

    /// Text typed at `offset` looks like the letter before it. At the start of a
    /// line it looks like the letter after it; on an empty line like the line above.
    fn marks_for_typing(&self, offset: usize) -> Marks {
        let before = self.content[..offset].chars().next_back();
        let after = self.content[offset..].chars().next().filter(|c| *c != '\n');
        match (before, after) {
            (Some('\n') | None, Some(_)) => self.spans.at(offset),
            (Some(c), _) => self.spans.at(offset - c.len_utf8()),
            (None, None) => Marks::default(),
        }
    }

    /// Make the selection bold, italic or underlined (or plain again). With
    /// nothing selected it counts for what is typed next.
    pub fn toggle_mark(&mut self, mark: Mark, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if self.selected_range.is_empty() {
            let now = self.marks_now();
            self.typing = Some(now.with(mark, !now.has(mark)));
        } else {
            self.checkpoint(Edit::Other);
            self.spans.toggle(self.selected_range.clone(), mark);
            cx.emit(Changed);
        }
        cx.notify();
    }

    /// Put "• " in front of the lines of the selection, or take it off when they all have it.
    pub fn toggle_list(&mut self, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let sel = self.selected_range.clone();
        let first = self.content[..sel.start].rfind('\n').map_or(0, |i| i + 1);
        let lines: Vec<usize> = std::iter::once(first)
            .chain(self.content[first..sel.end].match_indices('\n').map(|(i, _)| first + i + 1))
            .collect();
        let all = lines.iter().all(|start| self.content[*start..].starts_with(BULLET));
        self.checkpoint(Edit::Other);
        let mut text = self.content.to_string();
        let (mut start, mut end) = (sel.start, sel.end);
        // From the last line up, so the places further up stay right.
        for line in lines.into_iter().rev() {
            let has = text[line..].starts_with(BULLET);
            let (cut, put) = match (all, has) {
                (true, _) => (BULLET.len(), ""),
                (false, true) => continue,
                (false, false) => (0, BULLET),
            };
            text.replace_range(line..line + cut, put);
            self.spans.edit(line..line + cut, put.len(), Marks::default());
            // Where a place in the text ends up after this line changed.
            let moved = |at: usize| match cut {
                0 if at >= line => at + put.len(),
                0 => at,
                _ if at >= line + cut => at - cut,
                _ => at.min(line),
            };
            (start, end) = (moved(start), moved(end));
        }
        self.content = text.into();
        self.selected_range = start..end;
        self.marked_range = None;
        self.typing = None;
        self.goal_x = None;
        cx.emit(Changed);
        cx.notify();
    }

    fn toggle_bold(&mut self, _: &ToggleBold, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_mark(Mark::Bold, cx);
    }

    fn toggle_italic(&mut self, _: &ToggleItalic, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_mark(Mark::Italic, cx);
    }

    fn toggle_underline(&mut self, _: &ToggleUnderline, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_mark(Mark::Underline, cx);
    }

    fn toggle_list_action(&mut self, _: &ToggleList, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_list(cx);
    }

    /// Replace a part of the text from outside (the signature of another account).
    /// Marks on the rest of the text stay where they are.
    pub fn replace_part(&mut self, range: Range<usize>, new_text: &str, cursor: usize, cx: &mut Context<Self>) {
        self.checkpoint(Edit::Other);
        self.content = (self.content[..range.start].to_owned() + new_text + &self.content[range.end..]).into();
        self.spans.edit(range, new_text.len(), Marks::default());
        let c = cursor.min(self.content.len());
        let c = if self.content.is_char_boundary(c) { c } else { 0 };
        self.selected_range = c..c;
        self.selection_reversed = false;
        self.marked_range = None;
        self.typing = None;
        cx.emit(Changed);
        cx.notify();
    }

    /// Replace the text and put the cursor at `cursor` (a byte offset). The new text is plain.
    /// Ctrl+Z does not bring the old text back.
    pub fn set_text(&mut self, text: impl Into<SharedString>, cursor: usize, cx: &mut Context<Self>) {
        self.content = text.into();
        self.spans = Spans::default();
        self.history.clear();
        self.typing = None;
        let c = cursor.min(self.content.len());
        self.selected_range = c..c;
        self.selection_reversed = false;
        self.marked_range = None;
        cx.emit(Changed);
        cx.notify();
    }

    pub fn cursor_offset(&self) -> usize {
        if self.selection_reversed { self.selected_range.start } else { self.selected_range.end }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot { text: self.content.clone(), spans: self.spans.clone(), selected: self.selected_range.clone() }
    }

    /// Remember the state before a change that is a step of its own.
    pub(super) fn checkpoint(&mut self, edit: Edit) {
        let at = self.cursor_offset();
        self.history.record(self.snapshot(), edit, at, at, Instant::now());
    }

    /// Replace `range` with `text` as one change the user made, so Ctrl+Z can take it back.
    pub(super) fn edit(
        &mut self,
        range: Range<usize>,
        text: &str,
        edit: Edit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let after = range.start + text.len();
        self.history.record(self.snapshot(), edit, self.cursor_offset(), after, Instant::now());
        let marks = self.marks_for_edit(&range);
        self.content = (self.content[..range.start].to_owned() + text + &self.content[range.end..]).into();
        self.spans.edit(range, text.len(), marks);
        self.selected_range = after..after;
        self.selection_reversed = false;
        self.marked_range = None;
        self.goal_x = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed);
        cx.notify();
    }

    fn restore(&mut self, s: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        let len = s.text.len();
        self.content = s.text;
        self.spans = s.spans;
        self.selected_range = s.selected.start.min(len)..s.selected.end.min(len);
        self.selection_reversed = false;
        self.marked_range = None;
        self.typing = None;
        self.goal_x = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed);
        cx.notify();
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if let Some(before) = self.history.undo(self.snapshot()) {
            self.restore(before, window, cx);
        }
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if let Some(after) = self.history.redo(self.snapshot()) {
            self.restore(after, window, cx);
        }
    }

    fn word_left(&mut self, _: &WordLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(word_left(&self.content, self.cursor_offset()), window, cx);
    }

    fn word_right(&mut self, _: &WordRight, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(word_right(&self.content, self.cursor_offset()), window, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(word_left(&self.content, self.cursor_offset()), window, cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(word_right(&self.content, self.cursor_offset()), window, cx);
    }

    /// Shift+Home: select to the start of the line.
    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        let start = line_at(&self.content, self.cursor_offset()).start;
        self.select_to(start, window, cx);
    }

    /// Shift+End: select to the end of the line.
    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        let end = line_at(&self.content, self.cursor_offset()).end;
        self.select_to(end, window, cx);
    }

    fn text_start(&mut self, _: &TextStart, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn text_end(&mut self, _: &TextEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn select_to_text_start(&mut self, _: &SelectToTextStart, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(0, window, cx);
    }

    fn select_to_text_end(&mut self, _: &SelectToTextEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), window, cx);
    }

    /// Ctrl+Backspace: the word before the cursor goes (or the selection).
    fn delete_word_left(&mut self, _: &DeleteWordLeft, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.cursor_offset();
        let range =
            if self.selected_range.is_empty() { word_left(&self.content, at)..at } else { self.selected_range.clone() };
        if !range.is_empty() {
            self.edit(range, "", Edit::Other, window, cx);
        }
    }

    /// Ctrl+Delete: up to the start of the next word goes (or the selection).
    fn delete_word_right(&mut self, _: &DeleteWordRight, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.cursor_offset();
        let range = if self.selected_range.is_empty() {
            at..word_right(&self.content, at)
        } else {
            self.selected_range.clone()
        };
        if !range.is_empty() {
            self.edit(range, "", Edit::Other, window, cx);
        }
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected_range.is_empty() {
            self.previous_boundary(self.cursor_offset())
        } else {
            self.selected_range.start
        };
        self.move_to(to, window, cx);
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected_range.is_empty() {
            self.next_boundary(self.selected_range.end)
        } else {
            self.selected_range.end
        };
        self.move_to(to, window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.vertical(-1);
        let goal = self.goal_x;
        self.move_to(to, window, cx);
        self.goal_x = goal;
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.vertical(1);
        let goal = self.goal_x;
        self.move_to(to, window, cx);
        self.goal_x = goal;
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.vertical(-1);
        self.select_to(to, window, cx);
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.vertical(1);
        self.select_to(to, window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx)
    }

    /// Start of the current hard line.
    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        let c = self.cursor_offset();
        let start = self.content[..c].rfind('\n').map(|i| i + 1).unwrap_or(0);
        self.move_to(start, window, cx);
    }

    /// End of the current hard line.
    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let c = self.cursor_offset();
        let end = self.content[c..].find('\n').map(|i| c + i).unwrap_or(self.content.len());
        self.move_to(end, window, cx);
    }

    /// Enter. In a list the next line starts with a bullet (or the next number)
    /// too; Enter on an empty list line ends the list.
    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.selected_range.start;
        let line_start = self.content[..at].rfind('\n').map_or(0, |i| i + 1);
        let line_end = self.content[at..].find('\n').map_or(self.content.len(), |i| at + i);
        let line = &self.content[line_start..line_end];
        let list = list_start(line).filter(|(len, _)| self.selected_range.is_empty() && at >= line_start + len);
        let sel = self.selected_range.clone();
        match list {
            Some((len, _)) if line.len() == len => self.edit(line_start..line_end, "", Edit::Other, window, cx),
            Some((len, number)) => {
                let next = match number {
                    Some(n) => format!("\n{}{}", n + 1, &line[len - 2..len]),
                    None => format!("\n{}", &line[..len]),
                };
                self.edit(sel, &next, Edit::Other, window, cx);
            }
            None => self.edit(sel, "\n", Edit::Other, window, cx),
        }
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            self.edit(self.selected_range.clone(), "", Edit::Other, window, cx);
            return;
        }
        let at = self.cursor_offset();
        let prev = self.previous_boundary(at);
        if prev != at {
            self.edit(prev..at, "", Edit::Deleting, window, cx);
        }
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            self.edit(self.selected_range.clone(), "", Edit::Other, window, cx);
            return;
        }
        let at = self.cursor_offset();
        let next = self.next_boundary(at);
        if next != at {
            self.edit(at..next, "", Edit::Deleting, window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.edit(self.selected_range.clone(), &text.replace("\r\n", "\n"), Edit::Other, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            crate::view::write_clipboard(self.content[self.selected_range.clone()].to_string(), cx);
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if !self.selected_range.is_empty() {
            crate::view::write_clipboard(self.content[self.selected_range.clone()].to_string(), cx);
            self.edit(self.selected_range.clone(), "", Edit::Other, window, cx);
        }
    }

    /// A double-click selects a word, a triple-click the line.
    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.close_spell_menu();
        self.is_selecting = true;
        let ix = self.index_for_position(event.position);
        match event.click_count {
            2 => self.select_range(word_at(&self.content, ix), window, cx),
            3.. => self.select_range(line_at(&self.content, ix), window, cx),
            _ if event.modifiers.shift => self.select_to(ix, window, cx),
            _ => self.move_to(ix, window, cx),
        }
    }

    fn select_range(&mut self, range: Range<usize>, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = range;
        self.selection_reversed = false;
        self.marked_range = None;
        self.typing = None;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            let ix = self.index_for_position(event.position);
            self.select_to(ix, window, cx);
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.marked_range = None;
        self.goal_x = None;
        self.typing = None;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.marked_range = None;
        self.typing = None;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    /// Where a byte offset is drawn, relative to the editor's top-left.
    pub(super) fn position_for(&self, offset: usize) -> Option<Point<Pixels>> {
        if self.last_layout_text != self.content {
            return None;
        }
        let lh = self.last_lh;
        let ranges = line_ranges(&self.content);
        for (range, (line, top)) in ranges.iter().zip(&self.last_lines) {
            if offset >= range.start && offset <= range.end {
                let p = line.position_for_index(offset - range.start, lh).unwrap_or(point(px(0.), px(0.)));
                return Some(point(p.x, *top + p.y));
            }
        }
        None
    }

    /// The byte offset nearest to a point relative to the editor's top-left.
    pub(super) fn offset_for(&self, p: Point<Pixels>) -> usize {
        if p.y < px(0.) {
            return 0;
        }
        let lh = self.last_lh;
        let ranges = line_ranges(&self.content);
        if self.last_layout_text != self.content || self.last_lines.len() != ranges.len() {
            return self.cursor_offset().min(self.content.len());
        }
        for (range, (line, top)) in ranges.iter().zip(&self.last_lines) {
            let h = line.size(lh).height.max(lh);
            if p.y < *top + h {
                let local = point(p.x.max(px(0.)), p.y - *top);
                let ix = match line.closest_index_for_position(local, lh) {
                    Ok(i) | Err(i) => i,
                };
                let raw = range.start + ix.min(range.end - range.start);
                return self.content.floor_char_boundary(raw.min(self.content.len()));
            }
        }
        self.content.len()
    }

    fn index_for_position(&self, position: Point<Pixels>) -> usize {
        match self.last_bounds {
            Some(b) => self.offset_for(point(position.x - b.left(), position.y - b.top())),
            None => self.content.len(),
        }
    }

    /// The offset one visual row up (-1) or down (+1), keeping the column.
    fn vertical(&mut self, dir: i32) -> usize {
        let c = self.cursor_offset();
        let Some(pos) = self.position_for(c) else { return c };
        let x = *self.goal_x.get_or_insert(pos.x);
        let y = pos.y + self.last_lh * dir as f32 + self.last_lh / 2.;
        if y < px(0.) {
            return 0;
        }
        self.offset_for(point(x, y))
    }

    /// The marks for text that takes the place of `range`: what was chosen with
    /// B, I or U, else those of the text it replaces, else of the letter before.
    pub(super) fn marks_for_edit(&self, range: &Range<usize>) -> Marks {
        match self.typing {
            Some(marks) => marks,
            None if !range.is_empty() => self.spans.at(range.start),
            None => self.marks_for_typing(range.start),
        }
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content.grapheme_indices(true).rev().find_map(|(i, _)| (i < offset).then_some(i)).unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content.grapheme_indices(true).find_map(|(i, _)| (i > offset).then_some(i)).unwrap_or(self.content.len())
    }
}

impl Render for TextArea {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let value = if window.is_a11y_active() { self.reader_text() } else { SharedString::default() };
        self.refresh_spelling(cx);
        let spell_menu = self.render_spell_menu(cx);
        div()
            .id("text-area")
            .role(gpui::Role::MultilineTextInput)
            .aria_label(self.name.clone().unwrap_or_else(|| self.placeholder.clone()))
            .when(self.name.is_some(), |d| d.aria_placeholder(self.placeholder.clone()))
            .aria_value(value)
            .key_context("TextArea")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::text_start))
            .on_action(cx.listener(Self::text_end))
            .on_action(cx.listener(Self::select_to_text_start))
            .on_action(cx.listener(Self::select_to_text_end))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_word_right))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::toggle_bold))
            .on_action(cx.listener(Self::toggle_italic))
            .on_action(cx.listener(Self::toggle_underline))
            .on_action(cx.listener(Self::toggle_list_action))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_click))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .min_h(scaled(self.line_px * 8.))
            .text_size(scaled(FONT_SIZE))
            .line_height(scaled(self.line_px))
            .text_color(Theme::text())
            .relative()
            .child(AreaElement { input: cx.entity() })
            .children(spell_menu)
    }
}

impl Focusable for TextArea {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests;
