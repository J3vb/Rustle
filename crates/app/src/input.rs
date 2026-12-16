//! A one-line text field, with an optional password mode.
//!
//! Adapted from GPUI's `examples/input.rs` (Apache-2.0, Zed Industries).

use std::ops::Range;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine, SharedString, Style, TextRun, UTF16Selection,
    UnderlineStyle, Window, actions, div, fill, point, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::editing::{Edit, History, line_at, word_at, word_left, word_right};
use crate::theme::{Theme, scaled};

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        SelectHome,
        SelectEnd,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        DeleteWordLeft,
        DeleteWordRight,
        Undo,
        Redo,
        Paste,
        Cut,
        Copy
    ]
);

const MASK: char = '•';

pub fn key_bindings() -> Vec<KeyBinding> {
    let ctx = Some("TextInput");
    vec![
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("ctrl-a", SelectAll, ctx),
        KeyBinding::new("ctrl-v", Paste, ctx),
        KeyBinding::new("ctrl-c", Copy, ctx),
        KeyBinding::new("ctrl-x", Cut, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("shift-home", SelectHome, ctx),
        KeyBinding::new("shift-end", SelectEnd, ctx),
        KeyBinding::new("ctrl-left", WordLeft, ctx),
        KeyBinding::new("ctrl-right", WordRight, ctx),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, ctx),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, ctx),
        KeyBinding::new("ctrl-backspace", DeleteWordLeft, ctx),
        KeyBinding::new("ctrl-delete", DeleteWordRight, ctx),
        KeyBinding::new("ctrl-z", Undo, ctx),
        KeyBinding::new("ctrl-y", Redo, ctx),
        KeyBinding::new("ctrl-shift-z", Redo, ctx),
    ]
}

/// Sent whenever the text changes.
pub struct Changed;

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    /// What a screen reader calls the field, when the placeholder is not a name.
    name: Option<SharedString>,
    masked: bool,
    /// No border or background of its own: the box around it draws them.
    bare: bool,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    /// Ctrl+Z and Ctrl+Y: earlier texts with their selection.
    history: History<(SharedString, Range<usize>)>,
}

impl EventEmitter<Changed> for TextInput {}

impl TextInput {
    pub fn new(placeholder: impl Into<SharedString>, tab_index: isize, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_index(tab_index).tab_stop(true),
            content: SharedString::default(),
            placeholder: placeholder.into(),
            name: None,
            masked: false,
            bare: false,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            history: History::default(),
        }
    }

    /// The name a screen reader says for the field, like the label shown beside it.
    pub fn named(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Show dots instead of the text, and refuse to copy it.
    pub fn password(mut self) -> Self {
        self.masked = true;
        self
    }

    /// Only the text: the caller draws the box (with an icon or a button inside it).
    /// The field fills the space left in that box.
    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// Select all text, so typing replaces it.
    pub fn select_everything(&mut self, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        cx.notify();
    }

    /// Put new text in from outside. Ctrl+Z does not bring the old text back.
    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.content = text.into();
        let end = self.content.len();
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.marked_range = None;
        self.history.clear();
        cx.emit(Changed);
        cx.notify();
    }

    /// Empty the box from outside, as one step Ctrl+Z can take back.
    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.content.is_empty() {
            return;
        }
        let cursor = self.cursor_offset();
        self.history.record(
            (self.content.clone(), self.selected_range.clone()),
            Edit::Other,
            cursor,
            0,
            Instant::now(),
        );
        self.content = SharedString::default();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed);
        cx.notify();
    }

    /// Jumps by word see a password as one word, so they tell nothing about it.
    fn word_before(&self, offset: usize) -> usize {
        if self.masked { 0 } else { word_left(&self.content, offset) }
    }

    fn word_after(&self, offset: usize) -> usize {
        if self.masked { self.content.len() } else { word_right(&self.content, offset) }
    }

    /// Replace `range` with `text` as one change the user made, so Ctrl+Z can take it back.
    fn edit(&mut self, range: Range<usize>, text: &str, edit: Edit, window: &mut Window, cx: &mut Context<Self>) {
        let after = range.start + text.len();
        self.history.record(
            (self.content.clone(), self.selected_range.clone()),
            edit,
            self.cursor_offset(),
            after,
            Instant::now(),
        );
        self.content = (self.content[..range.start].to_owned() + text + &self.content[range.end..]).into();
        self.selected_range = after..after;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed);
        cx.notify();
    }

    /// Put back a state from the undo or redo list.
    fn restore(&mut self, (text, selected): (SharedString, Range<usize>), window: &mut Window, cx: &mut Context<Self>) {
        self.content = text;
        self.selected_range = selected.start.min(self.content.len())..selected.end.min(self.content.len());
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed);
        cx.notify();
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        let now = (self.content.clone(), self.selected_range.clone());
        if let Some(before) = self.history.undo(now) {
            self.restore(before, window, cx);
        }
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        let now = (self.content.clone(), self.selected_range.clone());
        if let Some(after) = self.history.redo(now) {
            self.restore(after, window, cx);
        }
    }

    fn word_left(&mut self, _: &WordLeft, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.word_before(self.cursor_offset());
        self.move_to(to, window, cx);
    }

    fn word_right(&mut self, _: &WordRight, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.word_after(self.cursor_offset());
        self.move_to(to, window, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.word_before(self.cursor_offset());
        self.select_to(to, window, cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.word_after(self.cursor_offset());
        self.select_to(to, window, cx);
    }

    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(0, window, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), window, cx);
    }

    /// Ctrl+Backspace: the word before the cursor goes (or the selection).
    fn delete_word_left(&mut self, _: &DeleteWordLeft, window: &mut Window, cx: &mut Context<Self>) {
        let range = if self.selected_range.is_empty() {
            self.word_before(self.cursor_offset())..self.cursor_offset()
        } else {
            self.selected_range.clone()
        };
        if !range.is_empty() {
            self.edit(range, "", Edit::Other, window, cx);
        }
    }

    /// Ctrl+Delete: up to the start of the next word goes (or the selection).
    fn delete_word_right(&mut self, _: &DeleteWordRight, window: &mut Window, cx: &mut Context<Self>) {
        let range = if self.selected_range.is_empty() {
            self.cursor_offset()..self.word_after(self.cursor_offset())
        } else {
            self.selected_range.clone()
        };
        if !range.is_empty() {
            self.edit(range, "", Edit::Other, window, cx);
        }
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx)
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx)
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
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

    /// A double-click selects a word, a triple-click everything.
    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.is_selecting = true;
        let at = self.index_for_mouse_position(event.position);
        match event.click_count {
            2 if !self.masked => self.select_range(word_at(&self.content, at), window, cx),
            2.. => self.select_range(line_at(&self.content, at), window, cx),
            _ if event.modifiers.shift => self.select_to(at, window, cx),
            _ => self.move_to(at, window, cx),
        }
    }

    fn select_range(&mut self, range: Range<usize>, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = range;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = text.trim_end_matches(['\r', '\n']).replace(['\r', '\n'], " ");
            self.edit(self.selected_range.clone(), &text, Edit::Other, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.masked && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.masked && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
            self.edit(self.selected_range.clone(), "", Edit::Other, window, cx);
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed { self.selected_range.start } else { self.selected_range.end }
    }

    /// The text as drawn: the content, or one dot per character in password mode.
    fn display_text(&self) -> SharedString {
        if self.masked { self.content.chars().map(|_| MASK).collect::<String>().into() } else { self.content.clone() }
    }

    /// Byte offset in the content to byte offset in the drawn text.
    fn display_offset(&self, offset: usize) -> usize {
        if self.masked { self.content[..offset].chars().count() * MASK.len_utf8() } else { offset }
    }

    /// Byte offset in the drawn text back to byte offset in the content.
    fn content_offset(&self, offset: usize) -> usize {
        if !self.masked {
            return offset;
        }
        let chars = offset / MASK.len_utf8();
        self.content.char_indices().nth(chars).map(|(i, _)| i).unwrap_or(self.content.len())
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref()) else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        self.content_offset(line.closest_index_for_x(position.x - bounds.left()))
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
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content.grapheme_indices(true).rev().find_map(|(idx, _)| (idx < offset).then_some(idx)).unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        if self.masked {
            return Some(self.content[range].chars().map(|_| MASK).collect());
        }
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.range_to_utf16(&self.selected_range), reversed: self.selection_reversed })
    }

    fn set_selected_text_range(&mut self, range_utf16: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        if self.marked_range.is_some() {
            // The end of a composition (IME): its start was already a step for undo.
            self.content = (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..]).into();
            self.selected_range = range.start + new_text.len()..range.start + new_text.len();
            self.selection_reversed = false;
            self.marked_range.take();
            window.notify_text_input_changed(&self.focus_handle);
            cx.emit(Changed);
            cx.notify();
            return;
        }
        let edit = if range.is_empty() { Edit::typed(new_text) } else { Edit::Other };
        self.edit(range, new_text, edit, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        if self.marked_range.is_none() {
            let before = (self.content.clone(), self.selected_range.clone());
            self.history.record(before, Edit::Other, self.cursor_offset(), range.start, Instant::now());
        }
        self.content = (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..]).into();
        self.marked_range = (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        if last_layout.text != self.display_text() {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(bounds.left() + last_layout.x_for_index(self.display_offset(range.start)), bounds.top()),
            point(bounds.left() + last_layout.x_for_index(self.display_offset(range.end)), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_point = self.last_bounds?.localize(&point)?;
        let last_layout = self.last_layout.as_ref()?;
        if last_layout.text != self.display_text() {
            return None;
        }
        let utf8_index = self.content_offset(last_layout.closest_index_for_x(line_point.x));
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let selected = input.display_offset(input.selected_range.start)..input.display_offset(input.selected_range.end);
        let cursor = input.display_offset(input.cursor_offset());
        let style = window.text_style();

        let (display_text, text_color) = if input.content.is_empty() {
            (input.placeholder.clone(), Theme::muted())
        } else {
            (input.display_text(), style.color)
        };
        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = match input.marked_range.as_ref() {
            Some(marked) if !input.masked && !input.content.is_empty() => vec![
                TextRun { len: marked.start, ..run.clone() },
                TextRun {
                    len: marked.end - marked.start,
                    underline: Some(UnderlineStyle { color: Some(run.color), thickness: px(1.0), wavy: false }),
                    ..run.clone()
                },
                TextRun { len: display_text.len() - marked.end, ..run },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect(),
            _ => vec![run],
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window.text_system().shape_line(display_text, font_size, &runs, None);

        let (selection, cursor) = if selected.is_empty() {
            let x = if input.content.is_empty() { px(0.) } else { line.x_for_index(cursor) };
            (
                None,
                Some(fill(
                    Bounds::new(point(bounds.left() + x, bounds.top()), size(px(1.5), bounds.size.height)),
                    Theme::accent(),
                )),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(bounds.left() + line.x_for_index(selected.start), bounds.top()),
                        point(bounds.left() + line.x_for_index(selected.end), bounds.bottom()),
                    ),
                    Theme::selected(),
                )),
                None,
            )
        };
        PrepaintState { line: Some(line), cursor, selection }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(&focus_handle, ElementInputHandler::new(bounds, self.input.clone()), cx);
        if let Some(selection) = prepaint.selection.take() {
            window.paint_quad(selection)
        }
        let Some(line) = prepaint.line.take() else { return };
        let _ = line.paint(bounds.origin, window.line_height(), gpui::TextAlign::Left, None, window, cx);
        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }
        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        let role = if self.masked { gpui::Role::PasswordInput } else { gpui::Role::TextInput };
        div()
            .id("text-input")
            .role(role)
            .aria_label(self.name.clone().unwrap_or_else(|| self.placeholder.clone()))
            .when(self.name.is_some(), |d| d.aria_placeholder(self.placeholder.clone()))
            .aria_value(if self.masked || !window.is_a11y_active() {
                SharedString::default()
            } else {
                self.content.clone()
            })
            .flex()
            .items_center()
            .key_context("TextInput")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_word_right))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .overflow_hidden()
            .when(self.bare, |d| d.flex_1().min_w_0().h_full())
            .when(!self.bare, |d| {
                d.h(scaled(30.))
                    .px(px(10.))
                    .bg(Theme::bg())
                    .border_1()
                    .border_color(if focused { Theme::accent() } else { Theme::input_border() })
                    .rounded(px(4.))
            })
            .text_size(scaled(13.))
            .line_height(scaled(18.))
            .text_color(Theme::text())
            .child(TextElement { input: cx.entity() })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    struct Host {
        input: Entity<TextInput>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(300.)).child(self.input.clone())
        }
    }

    fn open(cx: &mut TestAppContext, masked: bool) -> (Entity<TextInput>, &mut VisualTestContext) {
        cx.update(|cx| cx.bind_keys(key_bindings()));
        let (host, cx) = cx.add_window_view(move |_, cx| {
            let input = cx.new(|cx| {
                let i = TextInput::new("type here", 0, cx);
                if masked { i.password() } else { i }
            });
            Host { input }
        });
        let input = host.read_with(cx, |h, _| h.input.clone());
        cx.update(|window, cx| window.focus(&input.read(cx).focus_handle.clone(), cx));
        cx.run_until_parked();
        (input, cx)
    }

    #[gpui::test]
    fn typing_and_editing(cx: &mut TestAppContext) {
        let (input, cx) = open(cx, false);
        cx.simulate_input("héllo");
        input.read_with(cx, |i, _| assert_eq!(i.text(), "héllo"));
        cx.simulate_keystrokes("backspace left left backspace");
        input.read_with(cx, |i, _| assert_eq!(i.text(), "hll", "deleted the é before the cursor"));
        cx.simulate_keystrokes("home");
        cx.simulate_input("X");
        cx.simulate_keystrokes("end");
        cx.simulate_input("Y");
        input.read_with(cx, |i, _| assert_eq!(i.text(), "XhllY"));
        cx.simulate_keystrokes("ctrl-a backspace");
        input.read_with(cx, |i, _| assert_eq!(i.text(), ""));
    }

    #[gpui::test]
    fn password_mode_hides_text_but_keeps_it(cx: &mut TestAppContext) {
        let (input, cx) = open(cx, true);
        cx.simulate_input("sécret");
        input.read_with(cx, |i, _| {
            assert_eq!(i.text(), "sécret");
            assert_eq!(i.display_text().as_ref(), "••••••");
            assert_eq!(i.display_offset(i.text().len()), 6 * MASK.len_utf8());
            assert_eq!(i.content_offset(MASK.len_utf8()), 1);
            assert_eq!(i.content_offset(2 * MASK.len_utf8()), 3, "after the 2-byte é");
        });
        cx.simulate_keystrokes("ctrl-a ctrl-c");
        let clip = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
        assert_ne!(clip.as_deref(), Some("sécret"), "passwords are never copied");
        // A jump by word goes over the whole password: it tells nothing about it.
        cx.simulate_keystrokes("end ctrl-left");
        input.read_with(cx, |i, _| assert_eq!(i.cursor_offset(), 0));
    }

    /// Overview 14 Dec: text editing basics (Ctrl+arrows, Ctrl+Backspace, Shift+Home/End).
    #[gpui::test]
    fn ctrl_keys_jump_select_and_delete_by_word(cx: &mut TestAppContext) {
        let (input, cx) = open(cx, false);
        cx.simulate_input("Dag Jan, hoe gaat het");
        cx.simulate_keystrokes("ctrl-left ctrl-left");
        input.read_with(cx, |i, _| assert_eq!(i.cursor_offset(), "Dag Jan, hoe ".len()));
        cx.simulate_keystrokes("ctrl-backspace");
        input.read_with(cx, |i, _| assert_eq!(i.text(), "Dag Jan, gaat het"));
        cx.simulate_keystrokes("ctrl-delete");
        input.read_with(cx, |i, _| assert_eq!(i.text(), "Dag Jan, het"));
        cx.simulate_keystrokes("ctrl-shift-right");
        input.read_with(cx, |i, _| assert_eq!(&i.text()[i.selected_range.clone()], "het"));
        cx.simulate_keystrokes("shift-home");
        input.read_with(cx, |i, _| assert_eq!(&i.text()[i.selected_range.clone()], "Dag Jan, "));
        cx.simulate_keystrokes("shift-end");
        input.read_with(cx, |i, _| assert_eq!(&i.text()[i.selected_range.clone()], "het"));
        cx.simulate_keystrokes("ctrl-right ctrl-shift-left");
        input.read_with(cx, |i, _| assert_eq!(&i.text()[i.selected_range.clone()], "het"));
    }

    /// Overview 14 Dec: Ctrl+Z / Ctrl+Y in every text field.
    #[gpui::test]
    fn ctrl_z_takes_back_a_word_at_a_time_and_ctrl_y_brings_it_again(cx: &mut TestAppContext) {
        let (input, cx) = open(cx, false);
        cx.simulate_input("hi you");
        cx.simulate_keystrokes("ctrl-z");
        input.read_with(cx, |i, _| assert_eq!(i.text(), "hi"));
        cx.simulate_keystrokes("ctrl-z");
        input.read_with(cx, |i, _| assert_eq!(i.text(), ""));
        cx.simulate_keystrokes("ctrl-z");
        input.read_with(cx, |i, _| assert_eq!(i.text(), "", "nothing more to take back"));
        cx.simulate_keystrokes("ctrl-y ctrl-shift-z");
        input.read_with(cx, |i, _| {
            assert_eq!(i.text(), "hi you");
            assert_eq!(i.cursor_offset(), 6);
        });
        // A deleted selection comes back selected.
        cx.simulate_keystrokes("shift-home backspace");
        input.read_with(cx, |i, _| assert_eq!(i.text(), ""));
        cx.simulate_keystrokes("ctrl-z");
        input.read_with(cx, |i, _| {
            assert_eq!(i.text(), "hi you");
            assert_eq!(i.selected_range, 0..6);
        });
        // Text put in from outside is not undone.
        input.update(cx, |i, cx| i.set_text("from outside", cx));
        cx.simulate_keystrokes("ctrl-z");
        input.read_with(cx, |i, _| assert_eq!(i.text(), "from outside"));
    }

    #[gpui::test]
    fn a_double_click_selects_the_word(cx: &mut TestAppContext) {
        let (input, cx) = open(cx, false);
        cx.simulate_input("Dag Jan");
        cx.run_until_parked();
        let at = input.read_with(cx, |i, _| i.last_bounds.expect("painted").origin) + point(px(2.), px(4.));
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Default::default(),
                click_count,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Default::default(),
                click_count,
            });
        }
        input.read_with(cx, |i, _| assert_eq!(&i.text()[i.selected_range.clone()], "Dag"));
    }
}
